//! `cargo xtask pocket [--out DIR] [--wasm-opt]`: builds the pocket web app (`apps/pocket`) into a
//! static site, ready for any static host (see `docs/pocket.md`):
//!
//! ```text
//! DIR/                  (default dist/pocket)
//!   vercel.json         the host's settings (cache rules); the site is in public/
//!   public/index.html   the page (never cached for long)
//!   public/pocket-<hash>.js, worklet-<hash>.js, pocket-<hash>.wasm   (cached for a year: a new
//!                       build has new names)
//!   public/manifest.webmanifest, icon.svg, icon-192.png, icon-512.png   (Add to Home screen)
//! ```
//!
//! The wasm module is built with the `pocket` profile for `wasm32-unknown-unknown` (rustup
//! target). `--wasm-opt` also shrinks it with binaryen's `wasm-opt -Oz` when that is on the PATH.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

const TARGET: &str = "wasm32-unknown-unknown";

/// Copied as they are: the web-app manifest ("Add to Home screen") and the icons it names.
const STATIC_FILES: [&str; 4] = ["manifest.webmanifest", "icon.svg", "icon-192.png", "icon-512.png"];

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let mut out = root.join("dist").join("pocket");
    let mut wasm_opt = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = PathBuf::from(it.next().ok_or("--out needs a folder")?),
            "--wasm-opt" => wasm_opt = true,
            other => return Err(format!("pocket: unknown argument {other} (usage: cargo xtask pocket [--out DIR] [--wasm-opt])")),
        }
    }
    let app = root.join("apps").join("pocket");
    crate::cargo(&["build", "--profile", "pocket", "--target", TARGET, "-p", "soundcraft-pocket"])
        .map_err(|e| format!("{e} (is the target installed? `rustup target add {TARGET}`)"))?;
    let (target_dir, version) = metadata(root)?;
    let built = target_dir.join(TARGET).join("pocket").join("soundcraft_pocket.wasm");
    let mut wasm = std::fs::read(&built).map_err(|e| format!("{}: {e}", built.display()))?;
    if wasm_opt {
        wasm = shrink(&built, &target_dir)?;
    }
    let read = |name: &str| std::fs::read_to_string(app.join("web").join(name)).map_err(|e| format!("apps/pocket/web/{name}: {e}"));
    let (page, script, worklet, host) = (read("index.html")?, read("pocket.js")?, read("worklet.js")?, read("vercel.json")?);

    let public = out.join("public");
    if out.exists() {
        std::fs::remove_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    }
    std::fs::create_dir_all(&public).map_err(|e| format!("{}: {e}", public.display()))?;
    let wasm_name = format!("pocket-{}.wasm", hash(&wasm));
    let worklet_name = format!("worklet-{}.js", hash(worklet.as_bytes()));
    let script_name = format!("pocket-{}.js", hash(script.as_bytes()));
    let stamp = format!("{version} \u{b7} {}", commit(root));
    let page = page
        .replace("__POCKET_JS__", &script_name)
        .replace("__POCKET_WASM__", &wasm_name)
        .replace("__POCKET_WORKLET__", &worklet_name)
        .replace("__POCKET_VERSION__", &stamp);
    for (name, bytes) in [
        ("index.html", page.as_bytes()),
        (script_name.as_str(), script.as_bytes()),
        (worklet_name.as_str(), worklet.as_bytes()),
        (wasm_name.as_str(), wasm.as_slice()),
    ] {
        std::fs::write(public.join(name), bytes).map_err(|e| format!("{name}: {e}"))?;
    }
    // The home-screen files keep their names (the manifest and the page refer to them).
    for name in STATIC_FILES {
        let from = app.join("web").join(name);
        std::fs::copy(&from, public.join(name)).map_err(|e| format!("apps/pocket/web/{name}: {e}"))?;
    }
    std::fs::write(out.join("vercel.json"), host).map_err(|e| format!("vercel.json: {e}"))?;
    println!("pocket: {} ({stamp}; wasm {} KB)", out.display(), wasm.len() / 1024);
    Ok(())
}

/// Cargo's target folder and the app's version.
fn metadata(root: &Path) -> Result<(PathBuf, String), String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo).args(["metadata", "--format-version", "1", "--no-deps"]).current_dir(root).output().map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let dir = v["target_directory"].as_str().ok_or("cargo metadata: no target_directory")?;
    let version = v["packages"]
        .as_array()
        .and_then(|ps| ps.iter().find(|p| p["name"] == "soundcraft-pocket"))
        .and_then(|p| p["version"].as_str())
        .unwrap_or("?")
        .to_string();
    Ok((PathBuf::from(dir), version))
}

/// The commit built: CI's, else git's (short), else "local".
fn commit(root: &Path) -> String {
    if let Ok(sha) = std::env::var("GITHUB_SHA")
        && sha.len() >= 7
    {
        return sha.chars().take(7).collect();
    }
    Command::new("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "local".into())
}

/// The first 16 hex digits of the content's SHA-256: a new name whenever the file changes.
fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

fn shrink(built: &Path, target_dir: &Path) -> Result<Vec<u8>, String> {
    let small = target_dir.join(TARGET).join("pocket").join("soundcraft_pocket.opt.wasm");
    let st = Command::new("wasm-opt")
        .arg("-Oz")
        .arg("--all-features")
        .arg(built)
        .arg("-o")
        .arg(&small)
        .status()
        .map_err(|e| format!("wasm-opt: {e} (install binaryen, or build without --wasm-opt)"))?;
    if !st.success() {
        return Err("wasm-opt failed".into());
    }
    std::fs::read(&small).map_err(|e| format!("{}: {e}", small.display()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_change_with_the_content() {
        assert_eq!(super::hash(b"a").len(), 16);
        assert_ne!(super::hash(b"a"), super::hash(b"b"));
    }
}
