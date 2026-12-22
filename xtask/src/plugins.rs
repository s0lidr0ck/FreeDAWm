//! `cargo xtask plugins [--release] [--out DIR] [--only ID,…]`: builds the exported FireStation
//! plug-ins (`crates/plugin-export`, see `docs/plugin-export.md`) and lays them out as installable
//! VST3 and CLAP bundles:
//!
//! ```text
//! DIR/                         (default <target>/plugins/<debug|release>)
//!   FreeDAWm Comp.vst3         one plug-in per file (the main download), likewise every other
//!   FreeDAWm Comp.clap         exported plug-in (Delay, Dist, Twine, Amp, Sat, Reverb, …)
//!   …
//!   FreeDAWm FireStation.vst3  all of them in one file (secondary)
//!   FreeDAWm FireStation.clap
//!   README.txt                 where collaborators copy them
//! ```
//!
//! Each file is the same crate built with `FREEDAWM_PLUGIN_EXPORT` naming the plug-ins it
//! exposes; the ids are the same in every file. VST3 bundles follow the SDK's layout for the OS
//! (`Contents/x86_64-win/X.vst3`, `Contents/MacOS/X` with `Info.plist` and `PkgInfo`,
//! `Contents/x86_64-linux/X.so`) and carry `Contents/Resources/moduleinfo.json`. On macOS the
//! CLAP is a bundle too, and both are signed ad hoc (`codesign -s -`) when `codesign` is there.

use soundcraft_plugin_export::{EXPORTS, Export, VENDOR, VERSION, VST3_SDK_VERSION, bundle_name, ids, selected};
use std::path::{Path, PathBuf};
use std::process::Command;

const USAGE: &str = "usage: cargo xtask plugins [--release] [--out DIR] [--only fs_comp,fs_delay,…]";

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let mut release = false;
    let mut out: Option<PathBuf> = None;
    let mut only: Option<Vec<String>> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--release" => release = true,
            "--out" => out = Some(PathBuf::from(it.next().ok_or("--out needs a folder")?)),
            "--only" => only = Some(it.next().ok_or("--only needs ids")?.split(',').map(str::to_string).collect()),
            other => return Err(format!("plugins: unknown argument {other} ({USAGE})")),
        }
    }
    let profile = if release { "release" } else { "debug" };
    let target_dir = target_dir(root)?;
    let out = out.unwrap_or_else(|| target_dir.join("plugins").join(profile));
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;

    // One file per plug-in, then the bundle of all of them.
    let mut variants: Vec<String> = EXPORTS.iter().map(|e| e.id.to_string()).collect();
    variants.push(EXPORTS.iter().map(|e| e.id).collect::<Vec<_>>().join(","));
    if let Some(only) = &only {
        variants.retain(|v| only.iter().any(|o| o == v) || (v.contains(',') && only.iter().any(|o| o == "bundle")));
        if variants.is_empty() {
            return Err(format!(
                "plugins: --only names no plug-in (ids: {}, or bundle)",
                EXPORTS.iter().map(|e| e.id).collect::<Vec<_>>().join(", ")
            ));
        }
    }
    let built = target_dir.join(profile).join(lib_file());
    for selection in &variants {
        let exports = selected(selection);
        let name = bundle_name(&exports);
        println!("plugins: building {name} ({selection})");
        let mut args = vec!["build", "--lib", "-p", "soundcraft-plugin-export"];
        if release {
            args.push("--release");
        }
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        crate::run_cargo(Command::new(cargo).args(&args).env("FREEDAWM_PLUGIN_EXPORT", selection), &args)?;
        let vst3 = out.join(format!("{name}.vst3"));
        let clap = out.join(format!("{name}.clap"));
        lay_out_vst3(&built, &vst3, &name, &exports)?;
        lay_out_clap(&built, &clap, &name, &exports)?;
        if cfg!(target_os = "macos") {
            sign(&vst3);
            sign(&clap);
        }
    }
    let readme = root.join("crates").join("plugin-export").join("README.md");
    std::fs::copy(&readme, out.join("README.txt")).map_err(|e| format!("{}: {e}", readme.display()))?;
    println!("plugins: {}", out.display());
    Ok(())
}

/// The cdylib's file name on this OS.
fn lib_file() -> &'static str {
    if cfg!(target_os = "macos") {
        "libsoundcraft_plugin_export.dylib"
    } else if cfg!(windows) {
        "soundcraft_plugin_export.dll"
    } else {
        "libsoundcraft_plugin_export.so"
    }
}

fn target_dir(root: &Path) -> Result<PathBuf, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo).args(["metadata", "--format-version", "1", "--no-deps"]).current_dir(root).output().map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    v["target_directory"].as_str().map(PathBuf::from).ok_or_else(|| "cargo metadata: no target_directory".to_string())
}

fn fresh(dir: &Path) -> Result<(), String> {
    if dir.exists() {
        if dir.is_dir() { std::fs::remove_dir_all(dir) } else { std::fs::remove_file(dir) }.map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    Ok(())
}

fn write(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()))
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::copy(from, to).map(|_| ()).map_err(|e| format!("{} → {}: {e}", from.display(), to.display()))
}

/// The VST3 bundle's architecture folder for this OS and CPU.
fn vst3_arch_folder() -> String {
    let arch = std::env::consts::ARCH;
    if cfg!(target_os = "macos") {
        "MacOS".to_string()
    } else if cfg!(windows) {
        if arch == "aarch64" { "arm64-win".to_string() } else { "x86_64-win".to_string() }
    } else {
        format!("{arch}-linux")
    }
}

fn lay_out_vst3(built: &Path, bundle: &Path, name: &str, exports: &[Export]) -> Result<(), String> {
    fresh(bundle)?;
    let contents = bundle.join("Contents");
    let exe = if cfg!(target_os = "macos") {
        name.to_string()
    } else if cfg!(windows) {
        format!("{name}.vst3")
    } else {
        format!("{name}.so")
    };
    copy(built, &contents.join(vst3_arch_folder()).join(exe))?;
    if cfg!(target_os = "macos") {
        write(&contents.join("Info.plist"), info_plist(name, &bundle_id(exports, "vst3")).as_bytes())?;
        write(&contents.join("PkgInfo"), b"BNDL????")?;
    }
    write(&contents.join("Resources").join("moduleinfo.json"), module_info(name, exports)?.as_bytes())
}

fn lay_out_clap(built: &Path, clap: &Path, name: &str, exports: &[Export]) -> Result<(), String> {
    fresh(clap)?;
    if cfg!(target_os = "macos") {
        let contents = clap.join("Contents");
        copy(built, &contents.join("MacOS").join(name))?;
        write(&contents.join("Info.plist"), info_plist(name, &bundle_id(exports, "clap")).as_bytes())?;
        write(&contents.join("PkgInfo"), b"BNDL????")
    } else {
        copy(built, clap)
    }
}

/// `com.freedawm.fs-comp.vst3`, `com.freedawm.firestation.clap`.
fn bundle_id(exports: &[Export], format: &str) -> String {
    let what = match exports {
        [one] => one.id.replace('_', "-"),
        _ => "firestation".to_string(),
    };
    format!("com.freedawm.{what}.{format}")
}

fn info_plist(name: &str, id: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>English</string>
	<key>CFBundleExecutable</key>
	<string>{name}</string>
	<key>CFBundleIdentifier</key>
	<string>{id}</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>{name}</string>
	<key>CFBundlePackageType</key>
	<string>BNDL</string>
	<key>CFBundleSignature</key>
	<string>????</string>
	<key>CFBundleShortVersionString</key>
	<string>{VERSION}</string>
	<key>CFBundleVersion</key>
	<string>{VERSION}</string>
	<key>NSHighResolutionCapable</key>
	<true/>
</dict>
</plist>
"#
    )
}

/// The VST3 SDK's `moduleinfo.json` (hosts read it instead of loading the binary to scan).
fn module_info(name: &str, exports: &[Export]) -> Result<String, String> {
    let classes: Vec<serde_json::Value> = exports
        .iter()
        .map(|e| {
            serde_json::json!({
                "CID": ids::class_id_string(e.id),
                "Category": "Audio Module Class",
                "Name": e.name,
                "Vendor": VENDOR,
                "Version": VERSION,
                "SDKVersion": VST3_SDK_VERSION,
                "Sub Categories": e.vst3_sub_categories.split('|').collect::<Vec<_>>(),
                "Class Flags": 0,
                "Cardinality": 2_147_483_647,
                "Snapshots": [],
            })
        })
        .collect();
    let info = serde_json::json!({
        "Name": name,
        "Version": VERSION,
        "Factory Info": {
            "Vendor": VENDOR,
            "URL": soundcraft_plugin_export::URL,
            "E-Mail": "",
            "Flags": { "Unicode": true, "Classes Discardable": false, "Component Non Discardable": false },
        },
        "Compatibility": [],
        "Classes": classes,
    });
    serde_json::to_string_pretty(&info).map_err(|e| e.to_string())
}

/// Ad-hoc code signature (macOS): what lets an unsigned plug-in load on Apple silicon.
fn sign(bundle: &Path) {
    match Command::new("codesign").args(["--force", "--sign", "-", "--timestamp=none"]).arg(bundle).status() {
        Ok(s) if s.success() => {}
        Ok(s) => eprintln!("plugins: codesign {} failed ({s})", bundle.display()),
        Err(e) => eprintln!("plugins: codesign not run for {} ({e})", bundle.display()),
    }
}
