use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::download_all_attachments::temporary_file;

const MAX_AUDIO: u64 = 24 << 20;

struct Model {
    file: &'static str,
    bytes: u64,
    sha256: &'static str,
}

fn model(request: &Value) -> Result<Model, String> {
    let quantized = request["quantized"] == true && request["gpu"] != true;
    let (file, bytes, sha256) = match (request["model"].as_str().unwrap_or_default(), quantized) {
        ("onnx-community/whisper-base", true) => (
            "ggml-base-q5_1.bin",
            59707625,
            "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
        ),
        ("onnx-community/whisper-base", false) => (
            "ggml-base.bin",
            147951465,
            "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
        ),
        ("onnx-community/whisper-large-v3-turbo", true) => (
            "ggml-large-v3-turbo-q5_0.bin",
            574041195,
            "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        ),
        ("onnx-community/whisper-large-v3-turbo", false) => (
            "ggml-large-v3-turbo.bin",
            1624555275,
            "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
        ),
        ("onnx-community/whisper-small", true) => (
            "ggml-small-q5_1.bin",
            190085487,
            "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
        ),
        ("onnx-community/whisper-small", false) => (
            "ggml-small.bin",
            487601967,
            "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
        ),
        ("onnx-community/whisper-tiny", true) => (
            "ggml-tiny-q5_1.bin",
            32152673,
            "818710568da3ca15689e31a743197b520007872ff9576237bda97bd1b469c3d7",
        ),
        ("onnx-community/whisper-tiny", false) => (
            "ggml-tiny.bin",
            77691713,
            "be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21",
        ),
        _ => return Err("Unknown Whisper model".into()),
    };
    Ok(Model { file, bytes, sha256 })
}

impl Model {
    fn download_prompt(&self, folder: &Path, request: &Value) -> Option<Value> {
        (request["download"] != self.file && !folder.join(self.file).is_file())
            .then(|| json!({"file":self.file, "bytes":self.bytes}))
    }

    fn save(&self, folder: &Path, mut reader: impl Read) -> Result<(), String> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let staged = folder.join(format!("{:032x}.part", u128::from_le_bytes(random)));
        let mut file = File::create_new(&staged).map_err(|e| e.to_string())?;
        let result = (move || {
            let mut hash = Sha256::new();
            let mut size = 0;
            let mut buffer = [0; 65536];
            loop {
                let n = reader
                    .read(&mut buffer)
                    .map_err(|_| "Whisper model download interrupted")?;
                if n == 0 {
                    break;
                }
                size += n as u64;
                if size > self.bytes {
                    return Err("Whisper model is larger than expected".to_owned());
                }
                hash.update(&buffer[..n]);
                file.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
            }
            let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if size != self.bytes || digest != self.sha256 {
                return Err("Whisper model verification failed".into());
            }
            file.sync_all().map_err(|e| e.to_string())
        })();
        let result = result.and_then(|()| std::fs::rename(&staged, folder.join(self.file)).map_err(|e| e.to_string()));
        if result.is_err() {
            let _ = std::fs::remove_file(staged);
        }
        result
    }
}

fn run(command: &mut Command, mut input: File, seconds: u64) -> std::io::Result<File> {
    input.rewind()?;
    let mut output = temporary_file()?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .env_remove("LD_PRELOAD")
        .env_remove("DYLD_INSERT_LIBRARIES")
        .stdin(input)
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(std::io::Error::other(status.to_string()));
            }
            output.rewind()?;
            return Ok(output);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn transcribe(request: &Value, models: &Path, audio: impl FnOnce() -> Result<File, String>) -> Result<String, String> {
    let model = model(request)?;
    let path = models.join(model.file);
    let language = request["language"].as_str().unwrap_or("auto");
    if language != "auto" && (!(2..=3).contains(&language.len()) || !language.bytes().all(|c| c.is_ascii_lowercase())) {
        return Err("Use auto or a Whisper language code such as en".into());
    }
    let cli = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .map(|dir| {
            dir.join(if cfg!(windows) {
                "whisper-cli.exe"
            } else {
                "whisper-cli"
            })
        })
        .find(|path| path.is_file())
        .ok_or("Add whisper.cpp's whisper-cli to PATH and restart Phoenix")?;
    let ffmpeg = crate::utils::find_ffmpeg().ok_or("Add FFmpeg to PATH and restart Phoenix")?;
    if !path.is_file() {
        if request["download"] != model.file {
            return Err(format!("Select {} to download the model", model.file));
        }
        let url = format!(
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{}",
            model.file
        );
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(4)
            .timeout_global(Some(Duration::from_secs(1200)))
            .build()
            .into();
        let response = agent
            .get(&url)
            .call()
            .map_err(|_| format!("Could not download {}", model.file))?;
        model.save(models, response.into_body().into_reader())?;
    }
    let mut decoder = Command::new(ffmpeg);
    decoder.args([
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "pipe",
        "-f",
        "ogg",
        "-i",
        "pipe:0",
        "-map",
        "0:a:0",
        "-t",
        "601",
        "-ac",
        "1",
        "-ar",
        "16000",
        "-c:a",
        "pcm_s16le",
        "-f",
        "wav",
        "pipe:1",
    ]);
    let wav = run(&mut decoder, audio()?, 30).map_err(|_| "FFmpeg could not decode this Ogg voice message")?;
    if wav.metadata().map_err(|e| e.to_string())?.len() > 600 * 32000 + 1024 {
        return Err("Choose a voice message under ten minutes".into());
    }
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|e| e.to_string())?;
    let work = std::env::temp_dir().join(format!("equicord-whisper-{:032x}", u128::from_le_bytes(random)));
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    let created = std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&work);
    #[cfg(not(unix))]
    let created = std::fs::create_dir(&work);
    created.map_err(|e| e.to_string())?;
    let mut whisper = Command::new(cli);
    whisper
        .current_dir(&work)
        .arg("-m")
        .arg(path)
        .args(["-l", language, "-nt", "-np", "-otxt", "-f", "-"]);
    if request["gpu"] != true {
        whisper.arg("-ng");
    }
    if request["translate"] == true {
        whisper.arg("-tr");
    }
    let mut text = String::new();
    let result = run(&mut whisper, wav, 600);
    let _ = std::fs::remove_file(work.join("-.txt"));
    let _ = std::fs::remove_dir(work);
    result
        .map_err(|_| "Whisper failed. Check the model and language settings")?
        .take(65537)
        .read_to_string(&mut text)
        .map_err(|_| "Could not read the Whisper transcript")?;
    if text.len() > 65536 {
        return Err("Whisper transcript exceeds 64 KB".into());
    }
    if text.trim().is_empty() {
        return Err("Whisper did not detect speech".into());
    }
    Ok(text.trim().to_owned())
}

pub(super) fn start(args: &Value) -> Result<Value, String> {
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    let request = &args[0];
    let url = request["url"].as_str().ok_or("Missing voice attachment")?;
    if !(url.starts_with("https://cdn.discordapp.com/attachments/")
        || url.starts_with("https://media.discordapp.net/attachments/"))
        || crate::api::fetch::origin(url).is_err()
    {
        return Err("Select a Discord voice attachment".into());
    }
    let models = crate::home().join("models/whisper");
    if let Some(prompt) = model(request)?.download_prompt(&models, request) {
        return Ok(prompt);
    }
    if ACTIVE.swap(true, Ordering::AcqRel) {
        return Ok(Value::Bool(false));
    }
    let request = request.clone();
    if std::thread::Builder::new()
        .spawn(move || {
            let result = transcribe(&request, &models, || {
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .https_only(true)
                    .max_redirects(0)
                    .proxy(None)
                    .timeout_global(Some(Duration::from_secs(60)))
                    .build()
                    .into();
                let response = agent
                    .get(request["url"].as_str().unwrap_or_default())
                    .call()
                    .map_err(|_| "Could not download the voice attachment")?;
                let mut input = temporary_file().map_err(|e| e.to_string())?;
                let mut reader = response.into_body().into_reader().take(MAX_AUDIO + 1);
                let size = std::io::copy(&mut reader, &mut input).map_err(|_| "Could not read the voice attachment")?;
                if size > MAX_AUDIO {
                    return Err("Voice attachment exceeds 24 MB".into());
                }
                Ok(input)
            });
            ACTIVE.store(false, Ordering::Release);
            let data = match result {
                Ok(text) => json!({"id":request["id"], "text":text}),
                Err(error) => json!({"id":request["id"], "error":error}),
            };
            crate::bridge::dispatch_event("equicord:voice-transcript", data);
        })
        .is_err()
    {
        ACTIVE.store(false, Ordering::Release);
        return Err("Could not start transcription".into());
    }
    Ok(Value::Bool(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_paths_only_use_supported_whisper_variants() {
        let mut request = json!({"model":"onnx-community/whisper-tiny", "quantized":true, "gpu":false});
        assert_eq!(model(&request).unwrap().file, "ggml-tiny-q5_1.bin");
        request["model"] = json!("onnx-community/whisper-large-v3-turbo");
        assert_eq!(model(&request).unwrap().file, "ggml-large-v3-turbo-q5_0.bin");
        request["gpu"] = json!(true);
        assert_eq!(model(&request).unwrap().file, "ggml-large-v3-turbo.bin");
        request["model"] = json!("../base");
        assert!(model(&request).is_err());
    }

    #[test]
    fn incomplete_or_modified_models_leave_no_files() {
        let dir = std::env::temp_dir().join(format!("eq-model-{}", std::process::id()));
        let model = Model {
            file: "test.bin",
            bytes: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        };
        for invalid in ["ab", "abd", "abcd"] {
            assert!(model.save(&dir, invalid.as_bytes()).is_err());
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        }
        model.save(&dir, &b"abc"[..]).unwrap();
        let file = dir.join(model.file);
        assert_eq!(std::fs::read(&file).unwrap(), b"abc");
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn missing_voice_models_require_the_exact_download_choice() {
        let folder = std::env::temp_dir().join(format!("eq-absent-{}", std::process::id()));
        let mut request = json!({"model":"onnx-community/whisper-small", "download":"ggml-tiny.bin"});
        let model = model(&request).unwrap();
        assert_eq!(
            model.download_prompt(&folder, &request).unwrap(),
            json!({"file":"ggml-small.bin","bytes":487601967})
        );
        request["download"] = json!("ggml-small.bin");
        assert!(model.download_prompt(&folder, &request).is_none());
    }

    #[test]
    fn voice_downloads_reject_other_hosts_and_paths() {
        for url in [
            "https://cdn.discordapp.com.example.org/attachments/1/a.ogg",
            "https://cdn.discordapp.com/avatars/1",
            "file:///test.ogg",
        ] {
            assert!(start(&json!([{"url":url}])).is_err());
        }
    }

    #[test]
    fn transcribes_a_local_ogg_with_whisper_cpp() {
        let Some(dir) = std::env::var_os("EQUICORD_TEST_WHISPER") else {
            return;
        };
        let folder = Path::new(&dir);
        let request = json!({"model":"onnx-community/whisper-tiny","quantized":true,"language":"auto","gpu":false});
        let text = transcribe(&request, folder, || {
            File::open(folder.join("input.ogg")).map_err(|e| e.to_string())
        })
        .unwrap();
        assert!(text.to_lowercase().contains("blue umbrella"), "{text}");
    }
}
