use std::panic::catch_unwind;

use crate::api::settings_model;
use crate::components::gpui;

/// A script for every frame that lowers the volume of Spotify embeds and leaves other pages alone.
fn script(volume_percent: f64) -> String {
    let volume = (volume_percent.clamp(0.0, 100.0) / 100.0).clamp(0.0, 1.0);
    format!(
        concat!(
            "(()=>{{",
            "if(!location.href.startsWith(\"https://open.spotify.com/embed/\"))return;",
            "globalThis._eqSpotifyVolume={volume:.4};",
            "if(globalThis._eqSpotifyPatched)return;",
            "globalThis._eqSpotifyPatched=true;",
            "const play=Audio.prototype.play;",
            "Audio.prototype.play=function(){{this.volume=globalThis._eqSpotifyVolume;return play.apply(this,arguments);}};",
            "}})();"
        ),
        volume = volume
    )
}

/// The script for the volume in the settings, or `None` while the plugin is off.
pub(super) fn configured() -> Option<String> {
    catch_unwind(|| {
        if !gpui::is_ready() || !settings_model::get_or("plugins.FixSpotifyEmbeds.enabled", false) {
            return None;
        }
        let volume = settings_model::value("plugins.FixSpotifyEmbeds.volume")
            .and_then(|v| v.as_f64())
            .unwrap_or(10.0);
        Some(script(volume))
    })
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_script_clamps_and_targets_spotify_embeds() {
        let low = script(-5.0);
        assert!(low.contains("https://open.spotify.com/embed/"));
        assert!(low.contains("_eqSpotifyVolume=0.0000"));

        let mid = script(10.0);
        assert!(mid.contains("_eqSpotifyVolume=0.1000"));
        assert!(mid.contains("Audio.prototype.play"));

        let high = script(250.0);
        assert!(high.contains("_eqSpotifyVolume=1.0000"));
    }

    #[test]
    #[cfg(feature = "quickjs")]
    fn spotify_embed_volume_applies_only_to_audio_when_play_starts() {
        let runtime = rquickjs::Runtime::new().unwrap();
        let context = rquickjs::Context::full(&runtime).unwrap();
        context.with(|ctx| {
            ctx.eval::<(), _>(
                r#"
                const location = { href: "https://open.spotify.com/track/test" };
                class HTMLMediaElement {
                    volume = 1;
                    play(value) { return this.volume * value; }
                }
                class Audio extends HTMLMediaElement {}
                const audio = new Audio();
                const video = new HTMLMediaElement();
                "#,
            )
            .unwrap();
            ctx.eval::<(), _>(script(10.0)).unwrap();
            assert_eq!(ctx.eval::<f64, _>("audio.play(2)").unwrap(), 2.0);
            ctx.eval::<(), _>("location.href = 'https://open.spotify.com/embed/track/test';")
                .unwrap();
            ctx.eval::<(), _>(script(25.0)).unwrap();
            assert_eq!(ctx.eval::<f64, _>("audio.volume").unwrap(), 1.0);
            assert_eq!(ctx.eval::<f64, _>("audio.play(2)").unwrap(), 0.5);
            ctx.eval::<(), _>("const wrapped = Audio.prototype.play;").unwrap();
            ctx.eval::<(), _>(script(75.0)).unwrap();
            assert!(ctx.eval::<bool, _>("wrapped === Audio.prototype.play").unwrap());
            assert_eq!(ctx.eval::<f64, _>("audio.play(2)").unwrap(), 1.5);
            assert_eq!(ctx.eval::<f64, _>("video.play(2)").unwrap(), 2.0);
        });
    }
}
