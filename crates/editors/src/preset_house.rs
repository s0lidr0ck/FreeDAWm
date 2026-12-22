//! Writing a user preset file.

use serde_json::Value;

/// Writes `body` as user preset `name` of `plugin` under the preset folder `root` (`None`: no
/// user presets). Returns the file's stem.
pub fn write_user_in(root: Option<&std::path::Path>, plugin: &str, name: &str, body: &Value) -> Result<String, String> {
    let dir = root.map(|d| d.join(crate::preset_folder_name(plugin))).ok_or("User presets need the desktop app")?;
    let clean = crate::sanitize_name(name.trim());
    let clean = if clean.is_empty() { "Preset".to_string() } else { clean };
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(format!("{clean}.json")), body.to_string()).map_err(|e| e.to_string())?;
    Ok(clean)
}
