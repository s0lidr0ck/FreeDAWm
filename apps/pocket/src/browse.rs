//! The preset browser's lists: a synth's factory presets with their group, tier and description,
//! grouped as the desktop's preset menu groups them (by the preset's own `group`, in the order the
//! groups first appear, "Other" for a preset without one; within a group in the presets' own
//! order, which runs by tier: Simple, Expected, Special, Wild), and the filtered list the page
//! shows (a group, the favourites, or everything, narrowed by a search).

use crate::engine::synth_id;
use soundcraft_dsp::plugins::fs::factory_presets;

/// One factory preset as the browser lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Its place in the synth's factory list (what the engine loads).
    pub index: usize,
    pub name: String,
    pub group: String,
    /// "Simple", "Expected", "Special", "Wild" or empty.
    pub tier: String,
    pub desc: String,
}

/// The group a preset without one goes under (as on the desktop).
pub const OTHER: &str = "Other";

/// Synth `synth`'s factory presets, in their own order. Parsing allocates: the page's thread only.
pub fn entries(synth: usize) -> Vec<Entry> {
    let Some(id) = synth_id(synth) else { return Vec::new() };
    factory_presets(id)
        .iter()
        .enumerate()
        .map(|(index, (list_name, json))| {
            let v: serde_json::Value = serde_json::from_str(json).unwrap_or(serde_json::Value::Null);
            let text = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::trim).unwrap_or("").to_string();
            let name = Some(text("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| (*list_name).to_string());
            let group = Some(text("group")).filter(|g| !g.is_empty()).unwrap_or_else(|| OTHER.to_string());
            Entry { index, name, group, tier: text("tier"), desc: text("desc") }
        })
        .collect()
}

/// The groups in the order they first appear.
pub fn groups(entries: &[Entry]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for e in entries {
        if !out.contains(&e.group) {
            out.push(e.group.clone());
        }
    }
    out
}

/// Which presets the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    All,
    Favourites,
    /// The group at this place in [`groups`].
    Group(usize),
}

impl Scope {
    /// The page's number for a scope: −1 all, −2 favourites, else a group.
    pub fn from_code(code: i32) -> Scope {
        match code {
            -2 => Scope::Favourites,
            c if c >= 0 => Scope::Group(usize::try_from(c).unwrap_or(0)),
            _ => Scope::All,
        }
    }
}

/// Whether `e` matches the search `query`: every word of it appears in the name, group, tier or
/// description, ignoring case. An empty query matches everything.
pub fn matches(e: &Entry, query: &str) -> bool {
    let hay = format!("{} {} {} {}", e.name, e.group, e.tier, e.desc).to_lowercase();
    query.split_whitespace().all(|w| hay.contains(&w.to_lowercase()))
}

/// The presets (their indices) in `scope` that match `query`, in list order. `favourite` says
/// whether a preset (by index) is starred.
pub fn filter(entries: &[Entry], scope: Scope, query: &str, favourite: impl Fn(usize) -> bool) -> Vec<usize> {
    let groups = groups(entries);
    entries
        .iter()
        .filter(|e| match scope {
            Scope::All => true,
            Scope::Favourites => favourite(e.index),
            Scope::Group(g) => groups.get(g).is_some_and(|name| *name == e.group),
        })
        .filter(|e| matches(e, query))
        .map(|e| e.index)
        .collect()
}

/// The preset `delta` steps on from `current` within `list`, going round; from a preset not in
/// the list, the list's first (stepping on) or last (stepping back). `None` for an empty list.
pub fn step_in(list: &[usize], current: usize, delta: i64) -> Option<usize> {
    if list.is_empty() {
        return None;
    }
    let n = i64::try_from(list.len()).ok()?;
    let at = match list.iter().position(|i| *i == current) {
        Some(p) => (i64::try_from(p).ok()? + delta.rem_euclid(n)).rem_euclid(n),
        None if delta < 0 => n - 1,
        None => 0,
    };
    list.get(usize::try_from(at).ok()?).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_synth_lists_its_presets_by_the_desktops_groups() {
        for synth in 0..3 {
            let e = entries(synth);
            assert_eq!(e.len(), crate::engine::preset_count(synth));
            let g = groups(&e);
            assert!(g.len() >= 3, "{synth}: {g:?}");
            // As the desktop menu: groups in first-appearance order, each preset in exactly one.
            let total: usize = (0..g.len()).map(|i| filter(&e, Scope::Group(i), "", |_| false).len()).sum();
            assert_eq!(total, e.len());
            assert!(e.iter().all(|x| !x.name.is_empty() && !x.group.is_empty()));
            for (i, x) in e.iter().enumerate() {
                assert_eq!(x.index, i);
            }
        }
        assert!(entries(9).is_empty());
    }

    #[test]
    fn groups_follow_first_appearance_and_missing_groups_are_other() {
        let mk = |name: &str, group: &str| Entry { index: 0, name: name.into(), group: group.into(), tier: String::new(), desc: String::new() };
        let e = vec![mk("a", "Bass"), mk("b", "Pad"), mk("c", "Bass"), mk("d", OTHER)];
        assert_eq!(groups(&e), vec!["Bass", "Pad", "Other"]);
    }

    fn sample() -> Vec<Entry> {
        let mk = |index: usize, name: &str, group: &str, tier: &str, desc: &str| Entry {
            index,
            name: name.into(),
            group: group.into(),
            tier: tier.into(),
            desc: desc.into(),
        };
        vec![
            mk(0, "Init", "Basics", "Simple", "Start here."),
            mk(1, "Warm Pad", "Pads", "Expected", "Slow and soft."),
            mk(2, "Acid Line", "Bass", "Special", "Squelchy resonance."),
            mk(3, "Glass Pad", "Pads", "Wild", "Bright shimmer."),
        ]
    }

    #[test]
    fn scopes_and_search_narrow_the_list() {
        let e = sample();
        assert_eq!(filter(&e, Scope::All, "", |_| false), vec![0, 1, 2, 3]);
        assert_eq!(filter(&e, Scope::Group(1), "", |_| false), vec![1, 3], "Pads");
        assert_eq!(filter(&e, Scope::Group(7), "", |_| false), Vec::<usize>::new());
        assert_eq!(filter(&e, Scope::Favourites, "", |i| i == 2 || i == 3), vec![2, 3]);
        assert_eq!(filter(&e, Scope::All, "pad", |_| false), vec![1, 3], "name, any case");
        assert_eq!(filter(&e, Scope::All, "squelch", |_| false), vec![2], "description");
        assert_eq!(filter(&e, Scope::All, "wild", |_| false), vec![3], "tier");
        assert_eq!(filter(&e, Scope::All, "pad bright", |_| false), vec![3], "every word");
        assert_eq!(filter(&e, Scope::Group(1), "warm", |_| false), vec![1]);
        assert_eq!(filter(&e, Scope::All, "  ", |_| false).len(), 4);
        assert_eq!(Scope::from_code(-1), Scope::All);
        assert_eq!(Scope::from_code(-2), Scope::Favourites);
        assert_eq!(Scope::from_code(3), Scope::Group(3));
        assert_eq!(Scope::from_code(-9), Scope::All);
    }

    #[test]
    fn arrows_step_within_the_list() {
        let list = [1, 3, 7];
        assert_eq!(step_in(&list, 3, 1), Some(7));
        assert_eq!(step_in(&list, 7, 1), Some(1), "round the end");
        assert_eq!(step_in(&list, 1, -1), Some(7), "round the start");
        assert_eq!(step_in(&list, 5, 1), Some(1), "from outside the list: its first");
        assert_eq!(step_in(&list, 5, -1), Some(7), "or its last");
        assert_eq!(step_in(&[], 0, 1), None);
        assert_eq!(step_in(&list, 1, i64::MIN), Some(list[(i64::MIN.rem_euclid(3)) as usize]));
        assert_eq!(step_in(&list, 7, i64::MAX), Some(list[((2 + i64::MAX.rem_euclid(3)) % 3) as usize]));
    }
}
