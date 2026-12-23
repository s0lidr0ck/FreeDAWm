//! FireStation's bundled factory presets, as the editors' preset browsers list and recall them.

use serde_json::{Map, Value, json};
use soundcraft_dsp::PluginInfo;
use soundcraft_dsp::plugins::fs::{FsPreset, factory_presets};
use std::collections::HashMap;
use std::sync::OnceLock;

/// A preset's values as `mix.module_params` takes them. As FireStation loads a preset, only the
/// values it lists are set (`loadPreset` sets each of `preset.values`), with the exceptions of
/// [`fill_missing`].
pub fn params_of(info: &PluginInfo, p: &FsPreset) -> Map<String, Value> {
    let mut m = p.values.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    fill_missing(info, &mut m);
    m
}

/// Parameters a preset that does not list them still sets, to their defaults, per plugin: Comp's
/// presets from before Multiband load in Parallel at the default crossovers, not in whatever split
/// the module was in. Every recall path (the editor, the drawer's menu, the browser) goes through
/// here, so a preset sounds the same wherever it is loaded.
const FILLED: &[(&str, &[&str])] = &[("fs_comp", &["split", "xoverLo", "xoverHi"])];

/// Adds [`FILLED`]'s parameters of `info`'s plugin that `params` does not list, at their defaults.
pub fn fill_missing(info: &PluginInfo, params: &mut Map<String, Value>) {
    let Some((_, ids)) = FILLED.iter().find(|(id, _)| *id == info.id) else { return };
    for id in *ids {
        if !params.contains_key(*id)
            && let Some(p) = info.param(id)
        {
            params.insert((*id).to_string(), json!(p.default));
        }
    }
}

/// A factory preset of `info`'s plugin: its name and the parameters to set. `None` if the JSON
/// is not a preset.
pub fn factory_recall(info: &PluginInfo, list_name: &str, json: &str) -> Option<(String, Map<String, Value>)> {
    let p = FsPreset::parse(json, info)?;
    let name = if p.name.trim().is_empty() { list_name.to_string() } else { p.name.clone() };
    Some((name, params_of(info, &p)))
}

/// A plugin's factory presets in one group: `(group, [(name, json)])`.
pub type FactoryGroup = (String, Vec<(&'static str, &'static str)>);

/// The factory presets of a plugin by group, in the order the groups first appear. A preset
/// without a group goes under "Other". Parsed once per process for every built-in (the preset
/// menu asks every frame while it is open); empty for a plugin without factory presets.
pub fn factory_groups(info: &PluginInfo) -> &'static [FactoryGroup] {
    static GROUPS: OnceLock<HashMap<&'static str, Vec<FactoryGroup>>> = OnceLock::new();
    let all = GROUPS
        .get_or_init(|| soundcraft_dsp::plugins().iter().filter(|p| !factory_presets(p.id).is_empty()).map(|p| (p.id, group_presets(p))).collect());
    all.get(info.id).map_or(&[], Vec::as_slice)
}

pub fn group_presets(info: &PluginInfo) -> Vec<FactoryGroup> {
    let mut out: Vec<FactoryGroup> = Vec::new();
    for (name, json) in factory_presets(info.id) {
        let group = FsPreset::parse(json, info).map(|p| p.group).filter(|g| !g.trim().is_empty()).unwrap_or_else(|| "Other".to_string());
        match out.iter_mut().find(|(g, _)| *g == group) {
            Some((_, list)) => list.push((name, json)),
            None => out.push((group, vec![(name, json)])),
        }
    }
    out
}

/// The name FireStation's own preset files carry for `plugin` (its engine's folder: `CompEngine`
/// for `fs_comp`), or the plugin id where FireStation had none. The app's tests hold this equal
/// to each engine's `EngineUi::user_presets`.
pub fn user_preset_key(plugin: &str) -> &str {
    match plugin {
        "fs_chamber" => "ChamberMade",
        "fs_cleanq" => "CleanQ",
        "fs_comp" => "CompEngine",
        "fs_delay" => "DelayEngine",
        "fs_dist" => "DistEngine",
        "fs_filter" => "FilterEngine",
        "fs_levelup" => "LevelUp",
        "fs_mod" => "ModEngine",
        "fs_pitch" => "PitchEngine",
        "fs_reverb" => "ReverbEngine",
        "fs_sat" => "SatEngine",
        "fs_shale" => "Shale",
        "fs_swale" => "Swale",
        "fs_tape" => "TapeEngine",
        "fs_transient" => "TransientEngine",
        "fs_twine" => "Twine",
        "fs_vint" => "VintEngine",
        other => other,
    }
}

/// A factory preset's modulation patch (`"modulation"` beside its values: a built-in synth's
/// matrix slots and macros, as `mix.instrument` takes it), if it has one.
pub fn factory_modulation(json: &str) -> Option<Value> {
    serde_json::from_str::<Value>(json).ok()?.get("modulation").filter(|m| !m.is_null()).cloned()
}

/// Text field `key` of a factory preset's JSON (`"tier"`, `"desc"`) as it is written there,
/// found without parsing (the menus ask every frame); `None` when it has none.
pub fn preset_field<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let open = format!("\"{key}\":\"");
    let start = json.find(&open)? + open.len();
    let rest = json.get(start..)?;
    let mut escaped = false;
    for (i, c) in rest.char_indices() {
        match c {
            '\\' if !escaped => escaped = true,
            '"' if !escaped => return rest.get(..i),
            _ => escaped = false,
        }
    }
    None
}

/// The presets of one group's submenu: a small heading wherever the tier changes (Simple,
/// Expected, Special, Wild: the built-in synths' presets carry one), then `row` for each.
pub fn tiered_rows(ui: &mut egui::Ui, list: &[(&'static str, &'static str)], mut row: impl FnMut(&mut egui::Ui, &'static str, &'static str)) {
    let mut last: Option<&str> = None;
    for (name, json) in list {
        let tier = preset_field(json, "tier");
        if let Some(t) = tier.filter(|t| last != Some(*t)) {
            ui.label(egui::RichText::new(t).small().weak());
        }
        last = tier;
        row(ui, name, json);
    }
}
