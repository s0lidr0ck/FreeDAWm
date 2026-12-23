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

/// A plug-in's user preset folder under the preset folder `root`.
pub fn user_dir_in(root: Option<&std::path::Path>, plugin: &str) -> Option<std::path::PathBuf> {
    root.map(|d| d.join(crate::preset_folder_name(plugin)))
}

/// The names of a plug-in's user presets under `root`, sorted.
pub fn user_names_in(root: Option<&std::path::Path>, plugin: &str) -> Vec<String> {
    let Some(dir) = user_dir_in(root, plugin) else { return Vec::new() };
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")))
                .filter_map(|p| p.file_stem().and_then(|x| x.to_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

/// A user preset's parameters under `root`, as the module takes them: only the plug-in's own,
/// never Bypass or what its editor keeps out of presets (`skip`), finite values only.
pub fn user_params_in(
    root: Option<&std::path::Path>,
    info: &soundcraft_dsp::PluginInfo,
    name: &str,
    skip: &[&str],
) -> Option<serde_json::Map<String, Value>> {
    let text = std::fs::read_to_string(user_dir_in(root, info.id)?.join(format!("{name}.json"))).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    Some(
        v.get("params")?
            .as_object()?
            .iter()
            .filter(|(k, val)| {
                info.params.iter().any(|p| p.id == k.as_str())
                    && k.as_str() != "bypass"
                    && !skip.contains(&k.as_str())
                    && val.as_f64().is_some_and(f64::is_finite)
            })
            .map(|(k, val)| (k.clone(), val.clone()))
            .collect(),
    )
}
