//! What the editors share with the narrow drawer: its width, a model switch's index, an IR's label.

use soundcraft_model::Insert;

/// Width of the drawer column.
pub const DRAWER_W: f32 = 280.0;
/// The current value of a choice parameter of `ins` as a whole index (its default when unset).
pub fn model_index(ins: &Insert, pid: &str) -> i32 {
    let p = soundcraft_dsp::plugin_info(&ins.plugin).and_then(|i| i.param(pid));
    p.map_or(0, |p| p.clamp(ins.params.get(pid).copied().unwrap_or(p.default)).round() as i32)
}

/// A cabinet impulse response's name as the drawer shows it: a bundled Fender IR by its mic and
/// position ("Twin 2x12 · R121 1 - Cap"), a Marshall one by its name, a file by its stem.
pub fn ir_label(reference: &str) -> String {
    const FENDER: &str = "1971 Fender Twin Reverb 2x12 Oxford 12T6-10 - ";
    match reference.strip_prefix("bundled:") {
        Some(name) => {
            let (folder, file) = name.split_once('/').unwrap_or(("", name));
            let stem = file.strip_suffix(".wav").unwrap_or(file);
            match stem.strip_prefix(FENDER) {
                Some(rest) => format!("Twin 2x12 · {rest}"),
                None if folder.is_empty() => stem.to_string(),
                None => format!("{folder} · {stem}"),
            }
        }
        None => std::path::Path::new(reference).file_stem().and_then(|s| s.to_str()).unwrap_or(reference).to_string(),
    }
}
