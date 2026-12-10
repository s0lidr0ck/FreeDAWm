//! More Clip menu commands: Regroup, Unloop, Clip Effects bypass/render, Conform to Tempo and
//! Remove Pitch Shift.

use super::more_util::{render_stretched, replace_clip};
use super::*;
use crate::cmd;
use serde_json::json;
use soundcraft_model::{Clip, ClipContent, ClipId, Session, TrackId};
use soundcraft_time::Samples;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "clip.regroup",
            "Regroup",
            ["Clip"],
            Some("Cmd+Alt+R"),
            "{clips?} — puts the clips back into one clip group (reusing their most common group)",
            has_selection,
            regroup
        ),
        cmd!(
            "clip.copy_to",
            "Duplicate to Track",
            [],
            None,
            "{clips?, track: id|name, at?: position for the first clip (default: keep the time)} — copies the clips onto another track of the same kind; the copies are selected",
            has_selection,
            copy_to
        ),
        cmd!(
            "clip.unloop",
            "Unloop...",
            ["Clip"],
            None,
            "{clips?, mode?: remove|flatten} — remove = keep only the original clip; flatten = keep the copies as ordinary clips",
            has_selection,
            unloop
        ),
        cmd!(
            "clip.effects_set",
            "Set Clip Effects",
            [],
            None,
            "{clips?, params: {name: number}} — stores clip-effect settings on the clips",
            has_selection,
            effects_set
        ),
        cmd!(
            "clip.module_add",
            "Add Clip Effects Module",
            [],
            None,
            "{clips?, plugin: id} — adds a built-in effect to the end of each clip's Clip Effects chain (at most 8; heard after the EQ, dynamics and gain, its latency taken off and its tail heard after the clip)",
            has_selection,
            module_add
        ),
        cmd!(
            "clip.module_remove",
            "Remove Clip Effects Module",
            [],
            None,
            "{clips?, module: id} — takes the module off each clip's Clip Effects chain",
            has_selection,
            module_remove
        ),
        cmd!(
            "clip.module_set",
            "Set Clip Effects Module",
            [],
            None,
            "{clips?, module: id, params?: {name: number}, bypass?: bool, move?: index} — sets the module's parameters, bypasses it or moves it in the chain",
            has_selection,
            module_set
        ),
        CommandSpec {
            id: "clip.module_state",
            label: "Store Clip Effects Module State",
            menu: &[],
            shortcut: None,
            params: "{clip: id, module: id, state: base64 | null} → {bytes}. A hosted Clip Effects module's own state, read from its running instance (as `mix.module_state` for an insert). Not undoable and not journaled (states can be large).",
            enabled: has_tracks,
            run: module_state,
            journal: false,
            undoable: false,
            view: false,
        },
        cmd!(
            "clip.effects_bypass",
            "Bypass",
            ["Clip", "Clip Effects"],
            None,
            "{clips?, value?: bool} (toggles when omitted)",
            has_selection,
            effects_bypass
        ),
        cmd!(
            "clip.effects_render",
            "Render",
            ["Clip", "Clip Effects"],
            None,
            "{clips?} — renders clip gain and fades into new audio and clears the clip effects",
            has_selection,
            effects_render
        ),
        cmd!(
            "clip.conform_to_tempo",
            "Conform to Tempo",
            ["Clip"],
            None,
            "{clips?, source_bpm?, keep_pitch?: bool} — stretches audio clips so their length in bars follows the session tempo (keeping the pitch on an Elastic track, or anywhere with keep_pitch); the first conform records the clip's tempo (an imported loop's tempo is recorded at import)",
            has_selection,
            conform
        ),
        cmd!(
            "clip.tempo_scale",
            "Scale Clip Tempo",
            ["Clip"],
            None,
            "{clips?, factor: 0.5|2 (0.25..4)} — halves or doubles the tempo recorded on audio clips (an imported loop's, or Conform to Tempo's) when it was read an octave off; nothing is stretched, Conform to Tempo uses the new tempo. Clips with no recorded tempo are left out; an error when none has one",
            has_selection,
            tempo_scale
        ),
        cmd!(
            "clip.remove_pitch_shift",
            "Remove Pitch Shift",
            ["Clip"],
            None,
            "{clips?} — re-renders vari-speed (stretched) clips with pitch preserved",
            has_selection,
            remove_pitch_shift
        ),
    ]
}

fn regroup(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    if ids.len() < 2 {
        return Err(bad("clip.regroup", "select two or more clips"));
    }
    let s = e.session_mut();
    let mut counts: std::collections::BTreeMap<u64, usize> = Default::default();
    for id in &ids {
        if let Some(g) = s.find_clip(*id).and_then(|(_, c)| c.group) {
            *counts.entry(g).or_default() += 1;
        }
    }
    let g = counts.iter().max_by_key(|(_, n)| **n).map(|(g, _)| *g).unwrap_or_else(|| s.alloc());
    let mut n = 0;
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            c.group = Some(g);
            n += 1;
        }
    }
    Ok(json!({"group": g, "clips": n}))
}

fn same_material(a: &Clip, b: &Clip) -> bool {
    a.length == b.length
        && (a.loop_id.is_some() && a.loop_id == b.loop_id
            || match (&a.content, &b.content) {
                (ClipContent::Audio { source: s1, offset: o1 }, ClipContent::Audio { source: s2, offset: o2 }) => s1 == s2 && o1 == o2,
                (ClipContent::Midi { sequence: q1 }, ClipContent::Midi { sequence: q2 }) => q1 == q2,
                (ClipContent::Video { source: s1, offset: o1 }, ClipContent::Video { source: s2, offset: o2 }) => s1 == s2 && o1 == o2,
                _ => false,
            })
}

/// The loop a clip belongs to: back-to-back copies of the same material. Origin first.
fn loop_chain(s: &Session, t: TrackId, id: ClipId) -> Vec<ClipId> {
    let Some(tr) = s.track(t) else { return Vec::new() };
    let clips = tr.clips();
    let Some(mut cur) = clips.iter().find(|c| c.id == id) else { return Vec::new() };
    let mut guard = 0;
    while let Some(prev) = clips.iter().find(|x| x.id != cur.id && x.end() == cur.start && same_material(x, cur)) {
        cur = prev;
        guard += 1;
        if guard > clips.len() {
            break;
        }
    }
    let mut chain = vec![cur.id];
    while let Some(next) = clips.iter().find(|x| !chain.contains(&x.id) && x.start == cur.end() && same_material(x, cur)) {
        chain.push(next.id);
        cur = next;
    }
    chain
}

fn unloop(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "clip.unloop";
    let remove = match str_param(p, "mode") {
        None | Some("remove") => true,
        Some("flatten") => false,
        Some(m) => return Err(bad(id, format!("unknown mode `{m}`"))),
    };
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    let mut done: Vec<ClipId> = Vec::new();
    let mut gone: Vec<ClipId> = Vec::new();
    let mut affected = 0;
    for cid in ids {
        if done.contains(&cid) {
            continue;
        }
        let Some(t) = s.find_clip(cid).map(|(t, _)| t) else { continue };
        let chain = loop_chain(s, t, cid);
        done.extend(chain.iter().copied());
        if chain.len() < 2 {
            continue;
        }
        let copies: Vec<ClipId> = chain.iter().skip(1).copied().collect();
        if let Some(pl) = s.track_mut(t).and_then(|tr| tr.playlist_mut()) {
            if remove {
                pl.clips.retain(|c| !copies.contains(&c.id));
                gone.extend(copies.iter().copied());
            } else {
                for c in pl.clips.iter_mut().filter(|c| chain.contains(&c.id)) {
                    c.group = None;
                    c.loop_id = None;
                }
            }
        }
        affected += copies.len();
    }
    if affected == 0 {
        return Err(bad(id, "the selection is not a looped clip"));
    }
    s.edit.selected_clips.retain(|c| !gone.contains(c));
    Ok(json!({"copies": affected, "removed": remove}))
}

fn effects_set(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let params = p.get("params").and_then(Value::as_object).ok_or_else(|| bad("clip.effects_set", "`params` must be an object of numbers"))?;
    let vals: Vec<(String, f64)> =
        params.iter().filter_map(|(k, v)| v.as_f64().filter(|x| x.is_finite()).map(|x| (k.chars().take(64).collect(), x))).collect();
    let s = e.session_mut();
    for id in &ids {
        let Some(c) = s.find_clip_mut(*id) else { continue };
        for (k, v) in &vals {
            c.set_effect(k, *v);
        }
    }
    Ok(json!({"clips": ids.len(), "params": vals.len()}))
}

fn module_add(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "clip.module_add";
    let plugin = p.get("plugin").and_then(Value::as_str).ok_or_else(|| bad(ID, "`plugin` must be an effect's id"))?;
    let Some(info) = soundcraft_mix::clip_module_plugin(plugin) else {
        return Err(bad(
            ID,
            format!(
                "{plugin} cannot go on a clip: the built-in effects and scanned CLAP and VST3 effects can (no instruments, meters or Audio Units)"
            ),
        ));
    };
    let ids: Vec<ClipId> = clip_ids_param(e, p);
    let s = e.session_mut();
    let mut added = Vec::new();
    for id in &ids {
        let Some(c) = s.find_clip_mut(*id).filter(|c| c.is_audio()) else { continue };
        if c.modules.len() >= soundcraft_model::MAX_CLIP_MODULES {
            continue;
        }
        let m = c.modules.iter().map(|m| m.id).max().unwrap_or(0).saturating_add(1);
        c.modules.push(soundcraft_model::ClipModule::new(m, info.id));
        added.push(json!({"clip": id.0, "module": m}));
    }
    if added.is_empty() {
        return Err(bad(ID, format!("select an audio clip with room for another module (at most {})", soundcraft_model::MAX_CLIP_MODULES)));
    }
    Ok(json!({"added": added}))
}

fn module_id(id: &str, p: &Value) -> Result<u32> {
    p.get("module").and_then(Value::as_u64).and_then(|m| u32::try_from(m).ok()).ok_or_else(|| bad(id, "`module` must be a module id"))
}

fn module_remove(e: &mut Engine, p: &Value) -> Result<Value> {
    let m = module_id("clip.module_remove", p)?;
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    let mut n = 0;
    for id in &ids {
        let Some(c) = s.find_clip_mut(*id) else { continue };
        let before = c.modules.len();
        c.modules.retain(|x| x.id != m);
        n += before - c.modules.len();
    }
    if n == 0 {
        return Err(bad("clip.module_remove", "no such module on the clips"));
    }
    Ok(json!({"removed": n}))
}

fn module_set(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "clip.module_set";
    let m = module_id(ID, p)?;
    let ids = clip_ids_param(e, p);
    let params: Vec<(String, f32)> = p
        .get("params")
        .and_then(Value::as_object)
        .map(|o| o.iter().filter_map(|(k, v)| Some((k.chars().take(64).collect(), v.as_f64().filter(|x| x.is_finite())? as f32))).collect())
        .unwrap_or_default();
    let bypass = p.get("bypass").and_then(Value::as_bool);
    let to = p.get("move").and_then(Value::as_u64).map(|x| usize::try_from(x).unwrap_or(usize::MAX));
    let s = e.session_mut();
    let mut n = 0;
    for id in &ids {
        let Some(c) = s.find_clip_mut(*id) else { continue };
        let Some(at) = c.modules.iter().position(|x| x.id == m) else { continue };
        n += 1;
        if let Some(x) = c.modules.get_mut(at) {
            let info = soundcraft_mix::clip_module_plugin(&x.plugin);
            for (k, v) in &params {
                // Only the module's own parameters, inside their range.
                if let Some(q) = info.and_then(|i| i.params.iter().find(|q| q.id == k)) {
                    x.params.insert(k.clone(), v.clamp(q.min, q.max));
                }
            }
            if let Some(b) = bypass {
                x.bypass = b;
            }
        }
        if let Some(to) = to {
            let x = c.modules.remove(at);
            let to = to.min(c.modules.len());
            c.modules.insert(to, x);
        }
    }
    if n == 0 {
        return Err(bad(ID, "no such module on the clips"));
    }
    Ok(json!({"clips": n}))
}

fn module_state(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "clip.module_state";
    let m = module_id(ID, p)?;
    let clip = p.get("clip").and_then(Value::as_u64).map(ClipId).ok_or_else(|| bad(ID, "`clip` must be a clip id"))?;
    let state = match p.get("state") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(soundcraft_model::b64::decode(s).ok_or_else(|| bad(ID, "`state` is not valid base64 (or is too large)"))?),
        Some(_) => return Err(bad(ID, "`state` must be a base64 string or null")),
    };
    let c = e.session_mut().find_clip_mut(clip).ok_or_else(|| bad(ID, "no such clip"))?;
    let x = c.modules.iter_mut().find(|x| x.id == m).ok_or_else(|| bad(ID, "no such module on the clip"))?;
    // Only a hosted module keeps a state of its own (a built-in's is its parameters).
    if !soundcraft_mix::is_third_party(&x.plugin) {
        return Err(bad(ID, "only a hosted (CLAP or VST3) module keeps a state of its own"));
    }
    let n = state.as_ref().map_or(0, Vec::len);
    match state {
        Some(bytes) => x.set_state_bytes(&bytes),
        None => x.state = None,
    }
    Ok(json!({"bytes": n}))
}

fn effects_bypass(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    if ids.is_empty() {
        return Err(bad("clip.effects_bypass", "select a clip"));
    }
    let s = e.session_mut();
    let on = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !ids.iter().all(|c| s.find_clip(*c).is_some_and(|(_, c)| c.effects_bypass)));
    for id in &ids {
        let Some(c) = s.find_clip_mut(*id) else { continue };
        c.effects_bypass = on;
    }
    Ok(json!({"bypass": on, "clips": ids.len()}))
}

fn effects_render(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let mut n = 0;
    for id in &ids {
        if crate::io::render_clip_gain(e, "clip.effects_render", *id)? {
            n += 1;
        }
        let s = e.session_mut();
        if let Some(c) = s.find_clip_mut(*id) {
            c.effects.clear();
            c.modules.clear();
            c.effects_bypass = false;
            c.fade_in.len = c.fade_in.len.min(c.length);
            c.fade_out.len = c.fade_out.len.min(c.length);
        }
    }
    Ok(json!({"rendered": n}))
}

pub(crate) fn conform(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "clip.conform_to_tempo";
    let ids = clip_ids_param(e, p);
    // A pitch-preserving stretch on any track, not only an Elastic one (an imported loop).
    let force = bool_or(p, "keep_pitch", false);
    let given = p.get("source_bpm").and_then(Value::as_f64).filter(|b| b.is_finite());
    if let Some(b) = given
        && !(5.0..=1000.0).contains(&b)
    {
        return Err(bad(id, "source_bpm must be 5..1000"));
    }
    let s = e.session_mut();
    let mut out = Vec::new();
    // Clips on an Elastic track (any algorithm but Varispeed) keep their pitch: they are
    // rendered with the pitch-preserving stretch once the ratios are known.
    let mut elastic = Vec::new();
    for cid in ids {
        let Some((t, c)) = s.find_clip(cid).map(|(t, c)| (t, c.clone())) else { continue };
        if !c.is_audio() || c.edit_locked {
            continue;
        }
        let keeps_pitch = force || s.track(t).and_then(|x| x.elastic.as_deref()).is_some_and(|a| a != "varispeed");
        let bpm_key = format!("clip.bpm.{}", cid.0);
        let len_key = format!("clip.len0.{}", cid.0);
        let stretch = if c.stretch.is_finite() && c.stretch > 0.0 { c.stretch } else { 1.0 };
        let now = s.tempo.tempo_at_tick(s.tempo.samples_to_ticks(c.start, s.sample_rate));
        let src_bpm = given.unwrap_or_else(|| s.edit.value(&bpm_key, now));
        let len0 = s.edit.value(&len_key, c.length as f64 / stretch).max(1.0);
        s.edit.values.insert(bpm_key, src_bpm);
        s.edit.values.insert(len_key, len0);
        let ratio = (src_bpm / now).clamp(0.05, 20.0);
        let new_len = ((len0 * ratio).round() as Samples).max(1);
        out.push(json!({"clip": cid, "source_bpm": src_bpm, "bpm": now, "stretch": ratio}));
        if keeps_pitch {
            elastic.push((cid, ratio));
            continue;
        }
        if let Some(cl) = s.find_clip_mut(cid) {
            cl.stretch = ratio;
            cl.length = new_len;
            cl.fade_in.len = cl.fade_in.len.min(new_len);
            cl.fade_out.len = cl.fade_out.len.min(new_len);
        }
    }
    for (cid, ratio) in elastic {
        super::clip::elastic(e, &json!({"clips": [cid.0], "ratio": ratio, "render": force}))?;
    }
    Ok(json!({"clips": out}))
}

fn tempo_scale(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "clip.tempo_scale";
    let factor = p.get("factor").and_then(Value::as_f64).filter(|f| f.is_finite()).ok_or_else(|| bad(id, "`factor` required (0.5 or 2)"))?;
    if !(0.25..=4.0).contains(&factor) {
        return Err(bad(id, "factor must be 0.25..4"));
    }
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    let mut out = Vec::new();
    for cid in ids {
        if !s.find_clip(cid).is_some_and(|(_, c)| c.is_audio()) {
            continue;
        }
        let Some(was) = crate::io::recorded_tempo(s, cid) else { continue };
        let bpm = ((was * factor * 10.0).round() / 10.0).clamp(5.0, 1000.0);
        s.edit.values.insert(format!("clip.bpm.{}", cid.0), bpm);
        out.push(json!({"clip": cid, "was": was, "bpm": bpm}));
    }
    if out.is_empty() {
        return Err(bad(id, "no tempo is recorded on these clips: Detect Tempo or Conform to Tempo first"));
    }
    Ok(json!({"clips": out}))
}

fn remove_pitch_shift(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "clip.remove_pitch_shift";
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    let mut n = 0;
    for cid in ids {
        let Some((t, c)) = s.find_clip(cid).map(|(t, c)| (t, c.clone())) else { continue };
        s.edit.values.remove(&format!("clip.pitch.{}", cid.0));
        if !c.is_audio() || (c.stretch - 1.0).abs() < 1e-9 || !c.stretch.is_finite() {
            continue;
        }
        let Some(src) = render_stretched(s, id, &c, c.length)? else { continue };
        let mut nc = c.clone();
        nc.content = ClipContent::Audio { source: src, offset: 0 };
        nc.stretch = 1.0;
        replace_clip(s, t, cid, nc);
        n += 1;
    }
    Ok(json!({"clips": n}))
}

/// Duplicate clips onto another track (Ctrl+drag, Clip › Duplicate to Track).
fn copy_to(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    if ids.is_empty() {
        return Err(bad("clip.copy_to", "no clips"));
    }
    let to = track_param(e, "clip.copy_to", p, "track")?.ok_or_else(|| bad("clip.copy_to", "`track` required"))?;
    let at = position_param(e, "clip.copy_to", p, "at")?;
    let s = e.session();
    let from = ids.iter().find_map(|c| s.find_clip(*c)).map(|(t, _)| t).ok_or_else(|| bad("clip.copy_to", "no such clips"))?;
    let dest = crate::edit::destinations(s, &ids, from, to)
        .ok_or_else(|| bad("clip.copy_to", "the clips can't land there: past the last track, or on a track that can't hold them"))?;
    let first = ids.iter().filter_map(|c| s.find_clip(*c)).map(|(_, c)| c.start).min().unwrap_or(0);
    let delta = at.map_or(0, |a| a.max(0).saturating_sub(first));
    let copies: Vec<(TrackId, Clip)> = ids
        .iter()
        .filter_map(|c| s.find_clip(*c))
        .map(|(t, c)| {
            let mut nc = c.clone();
            nc.start = c.start.saturating_add(delta).max(0);
            nc.edit_locked = false;
            nc.time_locked = false;
            (crate::edit::lands(&dest, t), nc)
        })
        .collect();
    let s = e.session_mut();
    let mut new_ids = Vec::new();
    let mut placed = Vec::with_capacity(copies.len());
    for (t, mut c) in copies {
        c.id = s.new_clip_id();
        new_ids.push(c.id);
        placed.push((t, c));
    }
    // Together, so copies of a crossfaded pair keep their crossfade.
    crate::edit::put_clips(s, placed);
    s.edit.selected_clips = new_ids.clone();
    s.edit.selected_tracks = vec![to];
    Ok(json!({"clips": new_ids.iter().map(|c| c.0).collect::<Vec<_>>(), "track": to.0}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, SourceId, TrackKind};

    #[test]
    fn copy_to_duplicates_clips_onto_another_track_and_keeps_the_originals() {
        let mut e = crate::demo::demo_engine();
        let s = e.session();
        let kick = s.track_by_name("Kick").unwrap();
        let snare = s.track_by_name("Snare").unwrap().id;
        let keys = s.track_by_name("Keys").unwrap().id;
        let clip = kick.clips()[0].clone();
        let kick_before = kick.clips().to_vec();
        let snare_before = s.track(snare).unwrap().clips().len();
        let r = e.execute("clip.copy_to", &json!({"clips": [clip.id.0], "track": snare.0, "at": clip.start + 48000})).unwrap();
        let s = e.session();
        assert_eq!(s.track_by_name("Kick").unwrap().clips(), kick_before.as_slice(), "the original stays");
        let new_id = ClipId(r["clips"][0].as_u64().unwrap());
        let (t, copy) = s.find_clip(new_id).unwrap();
        assert_eq!(t, snare);
        assert_eq!((copy.start, copy.length, copy.content.clone()), (clip.start + 48000, clip.length, clip.content.clone()));
        assert_eq!(s.track(snare).unwrap().clips().len(), snare_before + 1);
        assert_eq!(s.edit.selected_clips, [new_id], "the copy is selected");
        assert_eq!(e.undo_label(), Some("Duplicate to Track"));
        // Without `at` the copy keeps its time; an instrument track can't hold audio.
        let r = e.execute("clip.copy_to", &json!({"clips": [clip.id.0], "track": "Snare"})).unwrap();
        let copy2 = e.session().find_clip(ClipId(r["clips"][0].as_u64().unwrap())).unwrap().1.clone();
        assert_eq!(copy2.start, clip.start);
        assert!(e.execute("clip.copy_to", &json!({"clips": [clip.id.0], "track": keys.0})).is_err());
        assert!(e.execute("clip.copy_to", &json!({"clips": [clip.id.0]})).is_err(), "`track` required");
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().track(snare).unwrap().clips().len(), snare_before);
    }

    fn engine_with(clips: &[(Samples, Samples, Samples)]) -> (Engine, TrackId, Vec<ClipId>) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let mut ids = Vec::new();
        for (st, len, off) in clips {
            let id = s.new_clip_id();
            crate::edit::place_clip(&mut s, t, Clip::audio(id, "c", SourceId(9), *off, *st, *len));
            ids.push(id);
        }
        s.edit.selected_tracks = vec![t];
        (Engine::new(s), t, ids)
    }

    /// Halve and Double Clip Tempo correct the recorded tempo, one undo step each, and stretch
    /// nothing; a clip with no recorded tempo is refused.
    #[test]
    fn a_recorded_clip_tempo_halves_and_doubles() {
        let (mut e, _, ids) = engine_with(&[(0, 1000, 0)]);
        let c = ids[0].0;
        assert!(e.execute("clip.tempo_scale", &json!({"clips": [c], "factor": 2.0})).is_err(), "no recorded tempo");
        assert!(e.execute("clip.tempo_scale", &json!({"clips": [c]})).is_err(), "factor required");
        e.session_mut().edit.values.insert(format!("clip.bpm.{c}"), 92.0);
        assert_eq!(crate::io::recorded_tempo(e.session(), ids[0]), Some(92.0));
        let steps = e.undo_history().len();
        let r = e.execute("clip.tempo_scale", &json!({"clips": [c], "factor": 0.5})).unwrap();
        assert_eq!(r["clips"][0]["bpm"], 46.0);
        assert_eq!(crate::io::recorded_tempo(e.session(), ids[0]), Some(46.0));
        assert_eq!(e.undo_history().len(), steps + 1, "one undo step");
        e.execute("clip.tempo_scale", &json!({"clips": [c], "factor": 2.0})).unwrap();
        e.execute("clip.tempo_scale", &json!({"clips": [c], "factor": 2.0})).unwrap();
        assert_eq!(crate::io::recorded_tempo(e.session(), ids[0]), Some(184.0));
        let clip = e.session().find_clip(ids[0]).unwrap().1.clone();
        assert_eq!((clip.length, clip.stretch), (1000, 1.0), "nothing is stretched");
        e.undo();
        assert_eq!(crate::io::recorded_tempo(e.session(), ids[0]), Some(92.0));
        assert!(e.execute("clip.tempo_scale", &json!({"clips": [c], "factor": 9.0})).is_err());
    }

    #[test]
    fn unloop_removes_copies() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0), (100, 100, 0), (200, 100, 0), (300, 100, 50)]);
        e.execute("clip.unloop", &json!({"clip": ids[1].0})).unwrap();
        let left: Vec<ClipId> = e.session().track(t).unwrap().clips().iter().map(|c| c.id).collect();
        assert_eq!(left, vec![ids[0], ids[3]]);
        assert!(e.execute("clip.unloop", &json!({"clip": ids[3].0})).is_err());
    }

    /// A 100-sample MIDI clip with one note, on a fresh instrument-less MIDI track.
    fn midi_engine() -> (Engine, TrackId, ClipId) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        let mut seq = soundcraft_midi::Sequence::default();
        seq.notes.push(soundcraft_midi::Note {
            probability: 100,
            pitch: 60,
            velocity: 100,
            muted: false,
            release_velocity: 64,
            channel: 0,
            start: 0,
            length: 240,
        });
        crate::edit::place_clip(&mut s, t, Clip::midi(id, "m", 0, 100, seq));
        s.edit.selected_tracks = vec![t];
        (Engine::new(s), t, id)
    }

    #[test]
    fn unloop_recognises_loops_after_source_edit() {
        let (mut e, t, id) = midi_engine();
        assert_eq!(e.execute("clip.loop", &json!({"clip": id.0, "count": 4})).unwrap()["loops"], 3);
        // Editing the source note makes the copies' content differ from it.
        if let Some(c) = e.session_mut().find_clip_mut(id)
            && let ClipContent::Midi { sequence } = &mut c.content
        {
            sequence.notes[0].length = 1100;
        }
        e.execute("clip.unloop", &json!({"clip": id.0})).unwrap();
        let left: Vec<ClipId> = e.session().track(t).unwrap().clips().iter().map(|c| c.id).collect();
        assert_eq!(left, vec![id]);
    }

    #[test]
    fn unloop_flatten_turns_loop_into_independent_clips() {
        let (mut e, t, id) = midi_engine();
        e.execute("clip.loop", &json!({"clip": id.0, "count": 3})).unwrap();
        e.execute("clip.unloop", &json!({"clip": id.0, "mode": "flatten"})).unwrap();
        assert_eq!(e.session().track(t).unwrap().clips().len(), 3);
        assert!(e.session().track(t).unwrap().clips().iter().all(|c| c.loop_id.is_none() && c.group.is_none()));
    }

    #[test]
    fn regroup_reuses_group() {
        let (mut e, _, ids) = engine_with(&[(0, 100, 0), (500, 100, 0), (900, 100, 0)]);
        let all: Vec<u64> = ids.iter().map(|c| c.0).collect();
        e.execute("clip.group", &json!({"clips": all})).unwrap();
        let g = e.session().find_clip(ids[0]).unwrap().1.group;
        e.execute("clip.ungroup", &json!({"clips": [ids[2].0]})).unwrap();
        e.execute("clip.regroup", &json!({"clips": all})).unwrap();
        assert!(ids.iter().all(|id| e.session().find_clip(*id).unwrap().1.group == g));
    }

    #[test]
    fn effects_bypass_and_clear() {
        let (mut e, _, ids) = engine_with(&[(0, 100, 0)]);
        e.execute("clip.effects_set", &json!({"clip": ids[0].0, "params": {"eq_gain_db": 3.0}})).unwrap();
        e.execute("clip.effects_bypass", &json!({"clip": ids[0].0})).unwrap();
        assert!(e.session().find_clip(ids[0]).unwrap().1.effects_bypass);
        e.execute("edit.copy_clip_effects", &json!({"clip": ids[0].0})).unwrap();
        assert_eq!(e.clipboard.clip_effects, vec![("eq_gain_db".to_string(), 3.0)]);
        e.execute("edit.clear_clip_effects", &json!({"clip": ids[0].0})).unwrap();
        assert!(e.session().find_clip(ids[0]).unwrap().1.effects.is_empty());
        e.execute("edit.paste_clip_effects", &json!({"clip": ids[0].0})).unwrap();
        assert_eq!(e.session().find_clip(ids[0]).unwrap().1.effects.len(), 1);
    }

    /// Clip Effects modules: any built-in effect goes on a clip (one undo step each), its
    /// parameters kept in range, moved, bypassed, copied with the clip's effects and taken off;
    /// a split's pieces keep the chain.
    #[test]
    fn clip_modules_add_set_move_copy_and_remove() {
        let (mut e, _, ids) = engine_with(&[(0, 1000, 0)]);
        let c = ids[0].0;
        let v = e.execute("clip.module_add", &json!({"clip": c, "plugin": "fs_reverb"})).unwrap();
        assert_eq!(v["added"][0]["module"], 1);
        e.execute("clip.module_add", &json!({"clip": c, "plugin": "lull"})).unwrap();
        assert!(e.execute("clip.module_add", &json!({"clip": c, "plugin": "subtractive_synth"})).is_err(), "no instruments");
        assert!(e.execute("clip.module_add", &json!({"clip": c, "plugin": "clap:x"})).is_err(), "no hosted plug-ins yet");
        e.execute("clip.module_set", &json!({"clip": c, "module": 2, "params": {"threshold": -500.0, "nonsense": 1.0}})).unwrap();
        let clip = |e: &Engine| e.session().find_clip(ids[0]).unwrap().1.clone();
        assert_eq!(clip(&e).modules[1].params.get("threshold"), Some(&-80.0), "clamped to the range");
        assert!(!clip(&e).modules[1].params.contains_key("nonsense"));
        e.execute("clip.module_set", &json!({"clip": c, "module": 2, "move": 0, "bypass": true})).unwrap();
        assert_eq!(clip(&e).modules.iter().map(|m| m.id).collect::<Vec<_>>(), vec![2, 1]);
        assert!(clip(&e).modules[0].bypass);
        e.undo();
        assert_eq!(clip(&e).modules.iter().map(|m| m.id).collect::<Vec<_>>(), vec![1, 2], "one undo step");
        e.execute("edit.copy_clip_effects", &json!({"clip": c})).unwrap();
        e.execute("edit.clear_clip_effects", &json!({"clip": c})).unwrap();
        assert!(clip(&e).modules.is_empty());
        e.execute("edit.paste_clip_effects", &json!({"clip": c})).unwrap();
        assert_eq!(clip(&e).modules.len(), 2);
        // Plain Paste puts a clipboard of modules only back too.
        e.execute("edit.clear_clip_effects", &json!({"clip": c})).unwrap();
        e.execute("edit.paste", &json!({"clips": [c]})).unwrap();
        assert_eq!(clip(&e).modules.len(), 2, "Edit › Paste");
        e.execute("clip.module_remove", &json!({"clip": c, "module": 1})).unwrap();
        assert_eq!(clip(&e).modules.len(), 1);
        // Saved and opened again: the chain is kept.
        let json = serde_json::to_string(e.session()).unwrap();
        let back: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(back.find_clip(ids[0]).unwrap().1.modules, clip(&e).modules);
    }

    /// A hosted Clip Effects module's own state is stored on its clip slot (no undo step, not
    /// journaled), saved and opened with the session; a built-in module has none; a module
    /// saved before states existed (parameters only) opens unchanged, with none.
    #[test]
    fn a_hosted_clip_modules_state_is_kept_per_slot() {
        let (mut e, _, ids) = engine_with(&[(0, 1000, 0)]);
        let c = ids[0].0;
        e.execute("clip.module_add", &json!({"clip": c, "plugin": "fs_reverb"})).unwrap();
        // A hosted module, as `clip.module_add` puts one (the scan is not run in tests).
        let mut hosted = soundcraft_model::ClipModule::new(2, "clap:test.state");
        hosted.params.insert("gain".into(), -6.0);
        e.session_mut().find_clip_mut(ids[0]).unwrap().modules.push(hosted.clone());
        let undo = e.can_undo();
        let blob = soundcraft_model::b64::encode(b"\x00plug-in state\xff");
        let r = e.execute("clip.module_state", &json!({"clip": c, "module": 2, "state": blob})).unwrap();
        assert_eq!(r["bytes"], 15);
        let clip = |e: &Engine| e.session().find_clip(ids[0]).unwrap().1.clone();
        assert_eq!(clip(&e).modules[1].state_bytes().unwrap(), b"\x00plug-in state\xff");
        assert_eq!(e.can_undo(), undo, "not undoable");
        assert!(e.journal.iter().all(|(id, _)| id != "clip.module_state"), "not journaled");
        assert!(e.execute("clip.module_state", &json!({"clip": c, "module": 1, "state": blob})).is_err(), "a built-in has none");
        assert!(e.execute("clip.module_state", &json!({"clip": c, "module": 9, "state": blob})).is_err());
        assert!(e.execute("clip.module_state", &json!({"clip": c, "module": 2, "state": "%%"})).is_err());
        // Saved and opened again.
        let json = serde_json::to_string(e.session()).unwrap();
        let back: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(back.find_clip(ids[0]).unwrap().1.modules, clip(&e).modules);
        // An older slot (parameters only) reads as before, and writes no state back.
        let old = r#"{"id":2,"plugin":"clap:test.state","params":{"gain":-6.0}}"#;
        let m: soundcraft_model::ClipModule = serde_json::from_str(old).unwrap();
        assert_eq!(m, hosted);
        assert_eq!(serde_json::to_string(&m).unwrap(), old);
        // null clears it.
        e.execute("clip.module_state", &json!({"clip": c, "module": 2, "state": null})).unwrap();
        assert_eq!(clip(&e).modules[1].state, None);
    }

    #[test]
    fn conform_follows_tempo() {
        let (mut e, _, ids) = engine_with(&[(0, 48_000, 0)]);
        e.execute("clip.conform_to_tempo", &json!({"clip": ids[0].0})).unwrap();
        assert_eq!(e.session().find_clip(ids[0]).unwrap().1.length, 48_000);
        e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clip": ids[0].0})).unwrap();
        let c = e.session().find_clip(ids[0]).unwrap().1.clone();
        assert_eq!(c.length, 96_000);
        assert!((c.stretch - 2.0).abs() < 1e-9);
    }

    #[test]
    fn remove_pitch_shift_renders() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let tone: Vec<f32> = (0..12_000).map(|i| (i as f32 * 0.07).sin() * 0.5).collect();
        let buf = soundcraft_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
        let src = crate::io::add_source(&mut s, "tone", buf, None, soundcraft_audio_io::FileFormat::Wav);
        let id = s.new_clip_id();
        let mut c = Clip::audio(id, "tone", src, 0, 0, 18_000);
        c.stretch = 1.5;
        crate::edit::place_clip(&mut s, t, c);
        s.edit.selected_clips = vec![id];
        s.edit.selected_tracks = vec![t];
        let mut e = Engine::new(s);
        let r = e.execute("clip.remove_pitch_shift", &json!({})).unwrap();
        assert_eq!(r["clips"], 1);
        let c = e.session().find_clip(id).unwrap().1.clone();
        assert_eq!(c.stretch, 1.0);
        assert_eq!(c.length, 18_000);
        assert_ne!(c.source(), Some(src));
    }

    fn peak_from(ch: &[f32], start: usize) -> f32 {
        ch.get(start..).unwrap_or(&[]).iter().fold(0.0f32, |m, x| m.max(x.abs()))
    }

    fn max_abs_diff(a: &[Vec<f32>], b: &[Vec<f32>]) -> f32 {
        a.iter().zip(b.iter()).flat_map(|(x, y)| x.iter().zip(y.iter()).map(|(p, q)| (p - q).abs())).fold(0.0f32, f32::max)
    }

    /// Gain and effects renders bake the current varispeed. The clip must not keep stretching the result.
    #[test]
    fn render_preserves_stretched_audio() {
        for command in ["clip.gain_render", "clip.effects_render"] {
            for ratio in [0.5_f64, 1.0, 2.0] {
                let mut s = Session::default();
                let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
                let tone: Vec<f32> = (0..9_600).map(|i| (i as f32 * 0.05).sin() * 0.4).collect();
                let buf = soundcraft_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
                let src = crate::io::add_source(&mut s, "tone", buf, None, soundcraft_audio_io::FileFormat::Wav);
                let id = s.new_clip_id();
                crate::edit::place_clip(&mut s, t, Clip::audio(id, "tone", src, 0, 0, 9_600));
                s.edit.selected_clips = vec![id];
                let mut e = Engine::new(s);
                e.execute("clip.gain", &json!({"clip": id.0, "db": -6.0})).unwrap();
                e.execute("clip.conform_to_tempo", &json!({"clip": id.0, "source_bpm": 120.0 * ratio})).unwrap();
                if command == "clip.effects_render" {
                    e.execute("clip.effects_set", &json!({"clip": id.0, "params": {"gain": 3.0}})).unwrap();
                }
                let range = e.session().find_clip(id).unwrap().1.range();
                let before = soundcraft_mix::render_clips(e.session(), t, range);
                e.execute(command, &json!({"clip": id.0})).unwrap();
                let c = e.session().find_clip(id).unwrap().1.clone();
                assert!((c.stretch - 1.0).abs() < 1e-9, "{command} ratio {ratio} left stretch {}", c.stretch);
                assert_eq!(c.gain_db, 0.0);
                let after = soundcraft_mix::render_clips(e.session(), t, range);
                let diff = max_abs_diff(&before, &after);
                assert!(diff < 1e-5, "{command} ratio {ratio} changed the audio by {diff}");
                if ratio < 1.0 {
                    let tail = before.first().map(|ch| peak_from(ch, ch.len() / 2)).unwrap_or(0.0);
                    assert!(tail > 0.02, "{command} conformed tail was silent before render: {tail}");
                }
            }
        }

        // Varispeed on a non-elastic track plays the whole material at the new speed (half the
        // length at ratio 0.5). Render still matches it.
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let tone: Vec<f32> = (0..9_600).map(|i| (i as f32 * 0.05).sin() * 0.4).collect();
        let buf = soundcraft_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
        let src = crate::io::add_source(&mut s, "tone", buf, None, soundcraft_audio_io::FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::audio(id, "tone", src, 0, 0, 9_600));
        s.edit.selected_clips = vec![id];
        let mut e = Engine::new(s);
        e.execute("clip.elastic_properties", &json!({"clip": id.0, "ratio": 0.5})).unwrap();
        e.execute("clip.gain", &json!({"clip": id.0, "db": -6.0})).unwrap();
        let range = e.session().find_clip(id).unwrap().1.range();
        let before = soundcraft_mix::render_clips(e.session(), t, range);
        e.execute("clip.gain_render", &json!({"clip": id.0})).unwrap();
        let c = e.session().find_clip(id).unwrap().1.clone();
        assert_eq!(c.length, 4_800);
        assert!((c.stretch - 1.0).abs() < 1e-9);
        let after = soundcraft_mix::render_clips(e.session(), t, range);
        assert!(max_abs_diff(&before, &after) < 1e-5);
    }
}
