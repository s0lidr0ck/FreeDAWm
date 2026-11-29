//! Quick edit: a handful of sliders over the loaded preset. Each slider is a [`Control`] that
//! moves one or more of the synth's own parameters; the edit keeps every parameter's value (the
//! preset's, then what the sliders changed), so the same plumbing takes more controls later (up to
//! a full editor: one control per parameter) and the result is an ordinary parameter set that can
//! be written as a preset in the desktop's format ([`Edit::preset_json`]).
//!
//! The controls per synth:
//! - its **macros**: the ones the preset assigns (a macro with no targets does nothing), named as
//!   the preset names them ("Macro n" when it does not), moving the synth's `macro1`–`macro4`
//!   exactly as the desktop's macro knobs do;
//! - **Burley**: Cutoff, Resonance, Filter Env (how far the envelope opens the filter: the
//!   subtractive sound's character), Attack, Release, Level;
//! - **Cicada**: Position (where in the wavetable it plays: its signature), Warp Amount, Cutoff,
//!   Resonance, Attack, Release, Level;
//! - **Steeple** (FM: no filter, each operator has its own envelope): Brightness (the levels of
//!   every operator that modulates another in the preset's algorithm, 0–200 % of the preset's),
//!   Attack and Release (the envelope times of every operator that is heard, ×⅛ to ×8 of the
//!   preset's), Level.

use crate::engine::{SYNTHS, synth_id};
use soundcraft_dsp::plugins::fs::factory_presets;
use soundcraft_dsp::plugins::{fm, preset_lab, synth_mod::MACRO_PARAMS};
use soundcraft_dsp::{ParamInfo, PluginInfo};
use std::collections::BTreeMap;

/// How a scaled control maps its slider to a factor of the preset's values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Curve {
    /// 0 to 2 times (the slider's middle: as the preset).
    Amount,
    /// ⅛ to 8 times, evenly in octaves (the middle: as the preset).
    Time,
}

impl Curve {
    fn factor(self, pos: f32) -> f32 {
        match self {
            Curve::Amount => 2.0 * pos,
            Curve::Time => 8f32.powf(2.0 * pos - 1.0),
        }
    }
}

/// What a control moves.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// One parameter, across its whole range (by index in the synth's parameter list).
    Param(usize),
    /// Several parameters scaled together from the preset's values.
    Scale { params: Vec<usize>, curve: Curve },
}

/// One slider.
#[derive(Debug, Clone, PartialEq)]
pub struct Control {
    /// A stable name ("cutoff", "macro2", "brightness"), for tests and later saving.
    pub key: String,
    pub label: String,
    pub kind: Kind,
}

/// A parameter change for the audio thread: (index in the synth's parameter list, value).
pub type Change = (usize, f32);

/// The quick edit of one synth's preset.
#[derive(Debug, Clone)]
pub struct Edit {
    pub synth: usize,
    pub preset: usize,
    info: &'static PluginInfo,
    /// The preset's value of every parameter (the default where it sets none).
    base: Vec<f32>,
    /// Every parameter's value now.
    now: Vec<f32>,
    controls: Vec<Control>,
    /// Each control's slider position, 0–1.
    pos: Vec<f32>,
    /// The preset's JSON (its name, group, modulation patch).
    json: &'static str,
}

fn index_of(info: &PluginInfo, id: &str) -> Option<usize> {
    info.params.iter().position(|p| p.id == id)
}

/// The operators (0-based) heard, and those that modulate another, in Steeple's `algorithm`.
fn fm_roles(algorithm: usize) -> (Vec<usize>, Vec<usize>) {
    let carriers = fm::CARRIERS.get(algorithm).copied().unwrap_or(1);
    let mods = fm::MODULATORS.get(algorithm).map_or(0, |m| m.iter().fold(0u8, |a, b| a | b));
    let ops = |mask: u8| (0..4).filter(|o| mask & (1 << o) != 0).collect();
    (ops(carriers), ops(mods))
}

impl Edit {
    /// The quick edit of synth `synth`'s factory preset `preset`; `None` if there is no such one.
    pub fn new(synth: usize, preset: usize) -> Option<Edit> {
        let id = synth_id(synth)?;
        let info = soundcraft_dsp::plugin_info(id)?;
        let (_, json) = factory_presets(id).get(preset)?;
        let parsed = preset_lab::parse(id, json)?;
        let base: Vec<f32> = info.params.iter().map(|p| parsed.value(p.id).map_or(p.default, |v| p.clamp(v))).collect();
        let mut controls = Vec::new();
        for (i, (name, targets)) in parsed.macros.iter().enumerate() {
            if *targets == 0 {
                continue;
            }
            let (Some(param), Some(index)) = (MACRO_PARAMS.get(i), MACRO_PARAMS.get(i).and_then(|m| index_of(info, m))) else { continue };
            let label = if name.trim().is_empty() { format!("Macro {}", i + 1) } else { name.trim().to_string() };
            controls.push(Control { key: (*param).to_string(), label, kind: Kind::Param(index) });
        }
        let direct = |key: &str, label: &str| index_of(info, key).map(|i| Control { key: key.into(), label: label.into(), kind: Kind::Param(i) });
        match id {
            "subtractive_synth" => controls.extend(
                [
                    direct("cutoff", "Cutoff"),
                    direct("resonance", "Resonance"),
                    direct("filter_env_amount", "Filter Env"),
                    direct("amp_attack", "Attack"),
                    direct("amp_release", "Release"),
                    direct("level", "Level"),
                ]
                .into_iter()
                .flatten(),
            ),
            "wavetable_synth" => controls.extend(
                [
                    direct("position", "Position"),
                    direct("warp_amount", "Warp Amount"),
                    direct("cutoff", "Cutoff"),
                    direct("resonance", "Resonance"),
                    direct("amp_attack", "Attack"),
                    direct("amp_release", "Release"),
                    direct("level", "Level"),
                ]
                .into_iter()
                .flatten(),
            ),
            "fm_synth" => {
                let algorithm = index_of(info, "algorithm").and_then(|i| base.get(i)).map_or(0, |v| v.round().max(0.0) as usize);
                let (heard, modulators) = fm_roles(algorithm);
                let of = |ops: &[usize], what: &str| ops.iter().filter_map(|o| index_of(info, &format!("op{}_{what}", o + 1))).collect::<Vec<_>>();
                let mut scaled = |key: &str, label: &str, params: Vec<usize>, curve: Curve| {
                    if !params.is_empty() {
                        controls.push(Control { key: key.into(), label: label.into(), kind: Kind::Scale { params, curve } });
                    }
                };
                scaled("brightness", "Brightness", of(&modulators, "level"), Curve::Amount);
                scaled("attack", "Attack", of(&heard, "attack"), Curve::Time);
                scaled("release", "Release", of(&heard, "release"), Curve::Time);
                controls.extend(direct("level", "Level"));
            }
            _ => {}
        }
        let mut e = Edit { synth, preset, info, now: base.clone(), base, pos: Vec::new(), controls, json };
        e.pos = (0..e.controls.len()).map(|c| e.preset_position(c)).collect();
        Some(e)
    }

    pub fn controls(&self) -> &[Control] {
        &self.controls
    }

    fn param(&self, index: usize) -> Option<&'static ParamInfo> {
        self.info.params.get(index)
    }

    /// Where control `c`'s slider sits for the preset as loaded.
    fn preset_position(&self, c: usize) -> f32 {
        match self.controls.get(c).map(|c| &c.kind) {
            Some(Kind::Param(i)) => self.param(*i).zip(self.base.get(*i)).map_or(0.0, |(p, v)| p.to_normalized(*v)),
            Some(Kind::Scale { .. }) => 0.5,
            None => 0.0,
        }
    }

    /// Control `c`'s slider position, 0–1.
    pub fn position(&self, c: usize) -> f32 {
        self.pos.get(c).copied().unwrap_or(0.0)
    }

    /// Control `c`'s value as text ("2.40 kHz", "35 %", "×0.50").
    pub fn text(&self, c: usize) -> String {
        match self.controls.get(c).map(|c| &c.kind) {
            Some(Kind::Param(i)) => self.param(*i).zip(self.now.get(*i)).map_or_else(String::new, |(p, v)| p.format(*v)),
            Some(Kind::Scale { curve: Curve::Amount, .. }) => format!("{:.0} %", 100.0 * Curve::Amount.factor(self.position(c))),
            Some(Kind::Scale { curve: Curve::Time, .. }) => format!("\u{d7}{:.2}", Curve::Time.factor(self.position(c))),
            None => String::new(),
        }
    }

    /// Moves control `c`'s slider to `pos` (0–1); returns the parameters that changed.
    pub fn set(&mut self, c: usize, pos: f32) -> Vec<Change> {
        let pos = if pos.is_finite() { pos.clamp(0.0, 1.0) } else { return Vec::new() };
        let Some(kind) = self.controls.get(c).map(|c| c.kind.clone()) else { return Vec::new() };
        if let Some(p) = self.pos.get_mut(c) {
            *p = pos;
        }
        let mut changes = Vec::new();
        match kind {
            Kind::Param(i) => {
                if let Some(p) = self.param(i) {
                    changes.push((i, p.from_normalized(pos)));
                }
            }
            Kind::Scale { params, curve } => {
                let f = curve.factor(pos);
                for i in params {
                    if let (Some(p), Some(b)) = (self.param(i), self.base.get(i)) {
                        changes.push((i, p.clamp(b * f)));
                    }
                }
            }
        }
        for (i, v) in &changes {
            if let Some(n) = self.now.get_mut(*i) {
                *n = *v;
            }
        }
        changes
    }

    /// Control `c` back to the preset's value; returns the parameters that changed.
    pub fn reset(&mut self, c: usize) -> Vec<Change> {
        let at = self.preset_position(c);
        let mut changes = self.set(c, at);
        // Back exactly to the preset's values (not through the slider's rounding).
        for (i, v) in &mut changes {
            if let Some(b) = self.base.get(*i) {
                *v = *b;
                if let Some(n) = self.now.get_mut(*i) {
                    *n = *b;
                }
            }
        }
        changes
    }

    /// Every parameter's value now, by id.
    pub fn values(&self) -> Vec<(&'static str, f32)> {
        self.info.params.iter().zip(&self.now).map(|(p, v)| (p.id, *v)).collect()
    }

    /// The parameters the sliders changed from the preset, by id.
    pub fn changed(&self) -> Vec<(&'static str, f32)> {
        self.info.params.iter().zip(self.now.iter().zip(&self.base)).filter(|(_, (n, b))| n != b).map(|(p, (n, _))| (p.id, *n)).collect()
    }

    /// The edited sound as a preset in the desktop's factory-preset format (the same JSON the
    /// desktop's preset menu reads): `name`, the preset's group, tier and modulation patch, and
    /// every parameter's value now.
    pub fn preset_json(&self, name: &str) -> String {
        let mut v: serde_json::Value = serde_json::from_str(self.json).unwrap_or_else(|_| serde_json::json!({}));
        let values: serde_json::Map<String, serde_json::Value> =
            self.values().into_iter().map(|(k, x)| (k.to_string(), serde_json::json!(x))).collect();
        if let Some(o) = v.as_object_mut() {
            o.insert("name".into(), serde_json::json!(name));
            o.insert("values".into(), serde_json::Value::Object(values));
        }
        v.to_string()
    }

    /// The sliders' changes as stored with a layer: parameter id → value (only those that
    /// differ from the preset), and the scaled sliders' positions (only those moved).
    pub fn stored(&self) -> (BTreeMap<String, f32>, BTreeMap<String, f32>) {
        let edits = self.changed().into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        let scales = self
            .controls
            .iter()
            .zip(&self.pos)
            .filter(|(c, p)| matches!(c.kind, Kind::Scale { .. }) && (**p - 0.5).abs() > 1e-6)
            .map(|(c, p)| (c.key.clone(), *p))
            .collect();
        (edits, scales)
    }

    /// Puts back a layer's stored changes ([`Edit::stored`]) over the preset; returns every
    /// parameter that differs from the preset now (to send to the synth).
    pub fn restore(&mut self, edits: &BTreeMap<String, f32>, scales: &BTreeMap<String, f32>) -> Vec<Change> {
        for (i, p) in self.info.params.iter().enumerate() {
            if let (Some(v), Some(n)) = (edits.get(p.id), self.now.get_mut(i)) {
                *n = p.clamp(*v);
            }
        }
        for c in 0..self.controls.len() {
            let pos = match &self.controls[c].kind {
                Kind::Param(i) => self.param(*i).zip(self.now.get(*i)).map_or(0.0, |(p, v)| p.to_normalized(*v)),
                Kind::Scale { .. } => scales.get(&self.controls[c].key).map_or(0.5, |v| v.clamp(0.0, 1.0)),
            };
            if let Some(p) = self.pos.get_mut(c) {
                *p = pos;
            }
        }
        self.info
            .params
            .iter()
            .enumerate()
            .filter(|(i, _)| self.now.get(*i) != self.base.get(*i))
            .filter_map(|(i, _)| self.now.get(i).map(|v| (i, *v)))
            .collect()
    }

    /// The preset's modulation patch (macros and matrix slots) as its JSON has it, if any.
    pub fn modulation(&self) -> Option<serde_json::Value> {
        serde_json::from_str::<serde_json::Value>(self.json).ok()?.get("modulation").filter(|m| !m.is_null()).cloned()
    }

    /// The synth's plugin id.
    pub fn plugin(&self) -> &'static str {
        self.info.id
    }

    /// The synth's name.
    pub fn synth_name(&self) -> &'static str {
        SYNTHS.get(self.synth).map_or("", |(_, n)| n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, preset_count};

    fn keys(e: &Edit) -> Vec<&str> {
        e.controls().iter().map(|c| c.key.as_str()).collect()
    }

    #[test]
    fn each_synth_gets_its_controls_after_the_macros() {
        let b = Edit::new(0, 0).unwrap();
        assert!(keys(&b).ends_with(&["cutoff", "resonance", "filter_env_amount", "amp_attack", "amp_release", "level"]), "{:?}", keys(&b));
        let c = Edit::new(1, 0).unwrap();
        assert!(keys(&c).ends_with(&["position", "warp_amount", "cutoff", "resonance", "amp_attack", "amp_release", "level"]));
        let s = Edit::new(2, 0).unwrap();
        assert!(keys(&s).ends_with(&["attack", "release", "level"]), "{:?}", keys(&s));
        assert!(Edit::new(3, 0).is_none() && Edit::new(0, 100_000).is_none());
    }

    #[test]
    fn macros_are_the_presets_own_named_and_assigned_ones() {
        let mut seen = 0;
        for synth in 0..3 {
            for preset in 0..preset_count(synth) {
                let e = Edit::new(synth, preset).unwrap();
                let id = synth_id(synth).unwrap();
                let parsed = preset_lab::parse(id, factory_presets(id)[preset].1).unwrap();
                let want: Vec<String> = parsed
                    .macros
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, t))| *t > 0)
                    .map(|(i, (n, _))| if n.trim().is_empty() { format!("Macro {}", i + 1) } else { n.trim().to_string() })
                    .collect();
                let got: Vec<&str> = e.controls().iter().filter(|c| c.key.starts_with("macro")).map(|c| c.label.as_str()).collect();
                assert_eq!(got, want, "{synth}/{preset}");
                seen += got.len();
            }
        }
        assert!(seen > 50, "the factory presets name their macros ({seen})");
    }

    #[test]
    fn a_slider_moves_its_parameter_and_double_tap_brings_back_the_preset() {
        let mut e = Edit::new(0, 0).unwrap();
        let c = e.controls().iter().position(|c| c.key == "cutoff").unwrap();
        let before = e.position(c);
        let changes = e.set(c, 1.0);
        assert_eq!(changes.len(), 1);
        assert!((changes[0].1 - 20_000.0).abs() < 1.0, "{changes:?}");
        assert!(e.text(c).contains("kHz"), "{}", e.text(c));
        assert_eq!(e.changed().len(), 1);
        let back = e.reset(c);
        assert!((e.position(c) - before).abs() < 1e-6);
        assert!(e.changed().is_empty(), "exactly the preset again: {back:?}");
        assert!(e.set(99, 0.5).is_empty() && e.set(c, f32::NAN).is_empty());
        assert_eq!(e.set(c, 7.0)[0].1, e.set(c, 1.0)[0].1, "kept in range");
    }

    #[test]
    fn steeple_scales_its_modulators_and_heard_operators() {
        assert_eq!(fm_roles(0), (vec![0], vec![1, 2, 3]), "4>3>2>1");
        assert_eq!(fm_roles(7), (vec![0, 1, 2, 3], vec![]), "all heard");
        assert_eq!(fm_roles(4), (vec![0, 2], vec![1, 3]), "2>1, 4>3");
        let mut e = Edit::new(2, 0).unwrap();
        let b = e.controls().iter().position(|c| c.key == "brightness");
        if let Some(b) = b {
            assert_eq!(e.text(b), "100 %");
            let down = e.set(b, 0.0);
            assert!(down.iter().all(|(_, v)| *v == 0.0), "no modulation: a pure carrier");
            let up = e.set(b, 1.0);
            assert!(!up.is_empty());
            e.reset(b);
        }
        let a = e.controls().iter().position(|c| c.key == "attack").unwrap();
        assert_eq!(e.text(a), "\u{d7}1.00");
        let slow = e.set(a, 1.0);
        let base = Edit::new(2, 0).unwrap();
        for (i, v) in slow {
            let p = &base.info.params[i];
            assert!(p.id.ends_with("_attack"));
            assert!((v - p.clamp(base.base[i] * 8.0)).abs() < 1e-3);
        }
        assert_eq!(e.text(a), "\u{d7}8.00");
    }

    #[test]
    fn the_edit_saves_as_a_desktop_preset_that_reads_back() {
        let mut e = Edit::new(1, 3).unwrap();
        let c = e.controls().iter().position(|c| c.key == "position").unwrap();
        e.set(c, 0.8);
        let json = e.preset_json("My Edit");
        let back = preset_lab::parse("wavetable_synth", &json).unwrap();
        assert_eq!(back.name, "My Edit");
        for (id, v) in e.values() {
            assert_eq!(back.value(id), Some(v), "{id}");
        }
        let orig = preset_lab::parse("wavetable_synth", factory_presets("wavetable_synth")[3].1).unwrap();
        assert_eq!(back.prepared, orig.prepared, "the modulation patch is kept");
        assert_eq!(back.group, orig.group);
        assert_eq!(e.synth_name(), "Cicada");
    }

    #[test]
    fn a_layers_stored_changes_come_back() {
        let mut e = Edit::new(2, 0).unwrap();
        let cut = e.controls().iter().position(|c| c.key == "level").unwrap();
        let att = e.controls().iter().position(|c| c.key == "attack").unwrap();
        e.set(cut, 0.25);
        e.set(att, 0.9);
        let (edits, scales) = e.stored();
        assert!(edits.contains_key("level") && scales.contains_key("attack"));
        let mut again = Edit::new(2, 0).unwrap();
        let changes = again.restore(&edits, &scales);
        assert_eq!(again.values(), e.values());
        assert!((again.position(cut) - e.position(cut)).abs() < 1e-6);
        assert!((again.position(att) - 0.9).abs() < 1e-6);
        assert_eq!(changes.len(), e.changed().len(), "every changed parameter is sent");
        assert!(Edit::new(0, 0).unwrap().restore(&BTreeMap::new(), &BTreeMap::new()).is_empty());
    }

    #[test]
    fn changes_are_heard_through_the_engine() {
        let mut e = Edit::new(0, 0).unwrap();
        let mut eng = Engine::new(48_000.0, 0, 0).unwrap();
        let c = e.controls().iter().position(|c| c.key == "level").unwrap();
        for (i, v) in e.set(c, 0.0) {
            assert!(eng.set_param_index(i, v));
        }
        eng.note_on(60, 100);
        let mut peak = 0.0f32;
        for block in 0..200 {
            let p = eng.render().iter().fold(0.0f32, |m, x| m.max(x.abs()));
            if block >= 100 {
                peak = peak.max(p); // after the level's own smoothing
            }
        }
        assert!(peak < 0.02, "level at its bottom (-48 dB): {peak}");
        assert!(!eng.set_param_index(9999, 1.0));
    }
}
