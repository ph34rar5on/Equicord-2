import { execFileSync, execSync } from "child_process";
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from "fs";
import { dirname, join } from "path";

const notices = new Map();

function collect(label, directory, files = []) {
    for (const entry of readdirSync(directory, { withFileTypes: true })) {
        if (entry.isFile() && /^(licen[cs]e|copying|notice|thirdpartynotices|unlicense)([-.].*)?$/i.test(entry.name))
            files.push(join(directory, entry.name));
    }
    if (!files.length) throw new Error(`Missing license for ${label}`);
    for (const path of files.sort()) {
        const text = readFileSync(path, "utf8").replace(/\r\n?/g, "\n").trim();
        if (!text) throw new Error(`Empty license in ${path}`);
        if (!notices.has(text)) notices.set(text, new Set());
        notices.get(text).add(label);
    }
}

const config = readFileSync("deny.toml", "utf8").replace(/#.*$/gm, "");
const targets = JSON.parse(config.match(/^targets\s*=\s*(\[[^\]]*\])/m)?.[1].replace(/,\s*\]$/, "]") ?? "[]");
if (!targets.length) throw new Error("Missing targets in deny.toml");

const crates = new Map();
for (const target of targets) {
    const metadata = JSON.parse(execFileSync("cargo", [
        "metadata", "--locked", "--all-features", "--format-version", "1", "--filter-platform", target,
    ], { maxBuffer: 16 * 1024 * 1024 }));
    for (const crate of metadata.packages) {
        if (crate.source) crates.set(`${crate.name} ${crate.version}`, dirname(crate.manifest_path));
    }
}

for (const label of [...crates.keys()].sort()) {
    const [name, version] = label.split(" ");
    const directory = crates.get(label);
    const extra = [];
    if (name === "iced-x86") extra.push(`licenses/iced-x86-${version}.txt`);
    if (name === "rquickjs-core" || name === "rquickjs-sys")
        extra.push(join(crates.get(`rquickjs ${version}`), "LICENSE"));
    if (name === "rquickjs-sys") extra.push(join(directory, "quickjs/LICENSE"));
    if (name === "ring" || name === "aws-lc-sys") {
        for (const entry of readdirSync(directory, { recursive: true, withFileTypes: true })) {
            if (entry.isFile() && entry.parentPath !== directory && entry.name.startsWith("LICENSE"))
                extra.push(join(entry.parentPath, entry.name));
        }
    }
    collect(`${label}  https://crates.io/api/v1/crates/${name}/${version}/download`, directory, extra);
}

const [{ devDependencies }] = JSON.parse(execSync("pnpm --dir plugins list --json --depth Infinity"));
const pending = [devDependencies.fflate, devDependencies["monaco-editor"]];
while (pending.length) {
    const dep = pending.pop();
    collect(`${dep.from} ${dep.version}  ${dep.resolved}`, dep.path);
    pending.push(...Object.values(dep.dependencies ?? {}));
}

const lines = ["Equicord third-party licenses and notices", "Each package links to its source archive."];
for (const [text, packages] of notices)
    lines.push("", "=".repeat(72), ...[...packages].sort(), "", text);

mkdirSync("dist", { recursive: true });
writeFileSync("dist/THIRD-PARTY-LICENSES.txt", lines.join("\n") + "\n");
