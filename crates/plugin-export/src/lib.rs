#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
//! FreeDAWm's FireStation plug-ins (the Rust engines of `soundcraft-dsp`) exported as VST3 and
//! CLAP plug-ins: one binary that is both a VST3 module (`GetPluginFactory`, one class per
//! plug-in) and a CLAP module (`clap_entry`, one descriptor per plug-in). The plug-in side of
//! both formats is written by hand here (no plug-in framework, no SDK files); see
//! `docs/plugin-export.md` for the layout, the id schemes and what the shell does.
//!
//! - [`ids`]: the stable identifiers (VST3 class ids, CLAP ids, parameter ids). Never change them.
//! - [`core`]: the format-agnostic shell: parameter values shared between threads, the versioned
//!   state blob, value ↔ text, and the audio-thread engine wrapping one `soundcraft_dsp` plug-in.
//! - [`irs`]: the cabinet impulse responses Amp runs on, built into the binary.
//! - [`editor`] (feature `editor`, on by default): the plug-ins' own FreeDAWm editors in the
//!   host's window, for the plug-ins in [`editor::EDITORS`]; the others show the host's generic
//!   parameter editor.
//! - `vst3` and `clap`: the two formats' C ABI (the only modules with `unsafe`).

pub mod assets;
pub mod core;
#[cfg(feature = "editor")]
pub mod editor;
pub mod ids;
pub mod irs;

mod clap;
mod vst3;

use soundcraft_dsp::PluginInfo;

/// The vendor every class and descriptor names.
pub const VENDOR: &str = "FreeDAWm";
/// The vendor's web address.
pub const URL: &str = "https://github.com/s0lidr0ck/FreeDAWm";
/// The plug-ins' version (the workspace version).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The VST3 SDK version the classes report (the interface revision they are written against).
pub const VST3_SDK_VERSION: &str = "VST 3.7.12";

/// One exported plug-in: which `soundcraft_dsp` engine and how each format describes it.
#[derive(Debug, Clone, Copy)]
pub struct Export {
    /// The `soundcraft_dsp` plugin id (`soundcraft_dsp::create`).
    pub id: &'static str,
    /// The name hosts list.
    pub name: &'static str,
    /// VST3 sub-categories (`PClassInfo2::subCategories`).
    pub vst3_sub_categories: &'static str,
    /// CLAP features (`clap_plugin_descriptor::features`), each NUL-terminated.
    pub clap_features: &'static [&'static str],
    /// A one-line description (CLAP).
    pub description: &'static str,
}

/// The exported plug-ins, in the order the factories list them.
pub const EXPORTS: [Export; 37] = [
    Export {
        id: "fs_comp",
        name: "FreeDAWm Comp",
        vst3_sub_categories: "Fx|Dynamics",
        clap_features: &["audio-effect\0", "compressor\0", "stereo\0", "mono\0"],
        description: "FireStation's compressor: three lanes, five detector styles and a sidechain input.\0",
    },
    Export {
        id: "fs_delay",
        name: "FreeDAWm Delay",
        vst3_sub_categories: "Fx|Delay",
        clap_features: &["audio-effect\0", "delay\0", "stereo\0", "mono\0"],
        description: "FireStation's delay, free or synced to the host tempo.\0",
    },
    Export {
        id: "fs_dist",
        name: "FreeDAWm Dist",
        vst3_sub_categories: "Fx|Distortion",
        clap_features: &["audio-effect\0", "distortion\0", "stereo\0", "mono\0"],
        description: "FireStation's distortion.\0",
    },
    Export {
        id: "fs_twine",
        name: "FreeDAWm Twine",
        vst3_sub_categories: "Fx|Dynamics|Mastering",
        clap_features: &["audio-effect\0", "limiter\0", "mastering\0", "stereo\0", "mono\0"],
        description: "FireStation's Twine: a clipper and a true-peak limiter, married, for mastering.\0",
    },
    Export {
        id: "fs_amp",
        name: "FreeDAWm Amp",
        vst3_sub_categories: "Fx|Distortion",
        clap_features: &["audio-effect\0", "distortion\0", "stereo\0", "mono\0"],
        description: "FireStation's guitar amps, with their cabinet impulse responses built in.\0",
    },
    Export {
        id: "fs_sat",
        name: "FreeDAWm Sat",
        vst3_sub_categories: "Fx|Distortion",
        clap_features: &["audio-effect\0", "distortion\0", "stereo\0", "mono\0"],
        description: "FireStation's saturation.\0",
    },
    Export {
        id: "fs_tape",
        name: "FreeDAWm Tape",
        vst3_sub_categories: "Fx|Distortion",
        clap_features: &["audio-effect\0", "distortion\0", "stereo\0", "mono\0"],
        description: "FireStation's tape machines: saturation, wow and flutter.\0",
    },
    Export {
        id: "fs_filter",
        name: "FreeDAWm Filter",
        vst3_sub_categories: "Fx|Filter",
        clap_features: &["audio-effect\0", "filter\0", "stereo\0", "mono\0"],
        description: "FireStation's filter: classic envelope, LFO and step filters, tempo-synced.\0",
    },
    Export {
        id: "fs_reverb",
        name: "FreeDAWm Reverb",
        vst3_sub_categories: "Fx|Reverb",
        clap_features: &["audio-effect\0", "reverb\0", "stereo\0", "mono\0"],
        description: "FireStation's reverb: rooms, halls, plate, spring, cloud and shimmer.\0",
    },
    Export {
        id: "fs_chamber",
        name: "FreeDAWm ChamberMade",
        vst3_sub_categories: "Fx|Reverb",
        clap_features: &["audio-effect\0", "reverb\0", "stereo\0", "mono\0"],
        description: "FireStation's ChamberMade: a reverb chamber you build yourself.\0",
    },
    Export {
        id: "fs_mod",
        name: "FreeDAWm Mod",
        vst3_sub_categories: "Fx|Modulation",
        clap_features: &["audio-effect\0", "chorus\0", "flanger\0", "phaser\0", "tremolo\0", "stereo\0", "mono\0"],
        description: "FireStation's modulation: choruses, flangers, phasers, tremolos and vibratos, tempo-synced.\0",
    },
    Export {
        id: "fs_pitch",
        name: "FreeDAWm Pitch",
        vst3_sub_categories: "Fx|Pitch Shift",
        clap_features: &["audio-effect\0", "pitch-shifter\0", "stereo\0", "mono\0"],
        description: "FireStation's pitch shifters: octaves, harmonies and whammy.\0",
    },
    Export {
        id: "fs_transient",
        name: "FreeDAWm Transient",
        vst3_sub_categories: "Fx|Dynamics",
        clap_features: &["audio-effect\0", "transient-shaper\0", "stereo\0", "mono\0"],
        description: "FireStation's transient shaper: attack and sustain, on anything.\0",
    },
    Export {
        id: "fs_swale",
        name: "FreeDAWm Swale",
        vst3_sub_categories: "Fx|Dynamics",
        clap_features: &["audio-effect\0", "transient-shaper\0", "stereo\0", "mono\0"],
        description: "FireStation's Swale: automatic volume swells, tempo-synced.\0",
    },
    Export {
        id: "fs_sift",
        name: "FreeDAWm Sift",
        vst3_sub_categories: "Fx|Dynamics",
        clap_features: &["audio-effect\0", "de-esser\0", "stereo\0", "mono\0"],
        description: "FireStation's Sift: a de-esser that also catches plosives.\0",
    },
    Export {
        id: "fs_manners",
        name: "FreeDAWm Manners",
        vst3_sub_categories: "Fx|EQ",
        clap_features: &["audio-effect\0", "equalizer\0", "stereo\0", "mono\0"],
        description: "FireStation's Manners: an automatic balance equaliser.\0",
    },
    Export {
        id: "fs_vint",
        name: "FreeDAWm Vint",
        vst3_sub_categories: "Fx|EQ",
        clap_features: &["audio-effect\0", "equalizer\0", "stereo\0", "mono\0"],
        description: "FireStation's Vint: vintage EQ and colour boxes.\0",
    },
    Export {
        id: "rez",
        name: "FreeDAWm Rez",
        vst3_sub_categories: "Fx|EQ|Dynamics",
        clap_features: &["audio-effect\0", "equalizer\0", "compressor\0", "stereo\0", "mono\0"],
        description: "Rez: a dynamic resonance suppressor, with a sidechain input.\0",
    },
    Export {
        id: "lull",
        name: "FreeDAWm Lull",
        vst3_sub_categories: "Fx|Dynamics",
        clap_features: &["audio-effect\0", "gate\0", "expander\0", "stereo\0", "mono\0"],
        description: "Lull: a gate and downward expander, with a sidechain input.\0",
    },
    Export {
        id: "sprawl",
        name: "FreeDAWm Sprawl",
        vst3_sub_categories: "Fx|Spatial",
        clap_features: &["audio-effect\0", "utility\0", "stereo\0", "mono\0"],
        description: "Sprawl: a four-band stereo imager.\0",
    },
    Export {
        id: "keel",
        name: "FreeDAWm Keel",
        vst3_sub_categories: "Fx|Distortion",
        clap_features: &["audio-effect\0", "distortion\0", "stereo\0", "mono\0"],
        description: "Keel: a bass amplifier.\0",
    },
    Export {
        id: "heft",
        name: "FreeDAWm Heft",
        vst3_sub_categories: "Fx|Distortion",
        clap_features: &["audio-effect\0", "distortion\0", "stereo\0", "mono\0"],
        description: "Heft: a bass enhancer, for low notes heard on small speakers.\0",
    },
    Export {
        id: "spectrum",
        name: "FreeDAWm Spectrum",
        vst3_sub_categories: "Fx|Analyzer",
        clap_features: &["audio-effect\0", "analyzer\0", "utility\0", "stereo\0", "mono\0"],
        description: "A spectrum analyser (passes the audio through untouched).\0",
    },
    Export {
        id: "loudness",
        name: "FreeDAWm Loudness Meter",
        vst3_sub_categories: "Fx|Analyzer",
        clap_features: &["audio-effect\0", "analyzer\0", "utility\0", "stereo\0", "mono\0"],
        description: "A BS.1770 loudness meter with loudness range (passes the audio through).\0",
    },
    Export {
        id: "phase_meter",
        name: "FreeDAWm Phase Meter",
        vst3_sub_categories: "Fx|Analyzer",
        clap_features: &["audio-effect\0", "analyzer\0", "utility\0", "stereo\0", "mono\0"],
        description: "A phase and correlation meter (passes the audio through).\0",
    },
    Export {
        id: "tuner",
        name: "FreeDAWm Tuner",
        vst3_sub_categories: "Fx|Analyzer",
        clap_features: &["audio-effect\0", "analyzer\0", "utility\0", "stereo\0", "mono\0"],
        description: "A tuner (passes the audio through, or mutes it).\0",
    },
    Export {
        id: "fs_cleanq",
        name: "FreeDAWm CleanQ",
        vst3_sub_categories: "Fx|EQ",
        clap_features: &["audio-effect\0", "equalizer\0", "stereo\0", "mono\0"],
        description: "FireStation's CleanQ: a 24-band dynamic equaliser with a ceiling, and a sidechain input.\0",
    },
    Export {
        id: "fs_copyq",
        name: "FreeDAWm CopyQ",
        vst3_sub_categories: "Fx|EQ|Mastering",
        clap_features: &["audio-effect\0", "equalizer\0", "mastering\0", "stereo\0", "mono\0"],
        description: "FireStation's CopyQ: a match equaliser.\0",
    },
    Export {
        id: "fs_levelup",
        name: "FreeDAWm LevelUp",
        vst3_sub_categories: "Fx|Dynamics|Mastering",
        clap_features: &["audio-effect\0", "compressor\0", "mastering\0", "stereo\0", "mono\0"],
        description: "FireStation's LevelUp: a LUFS gain-matching leveler with delivery metering, platform preview and dither.\0",
    },
    Export {
        id: "fs_shale",
        name: "FreeDAWm Shale",
        vst3_sub_categories: "Fx|Dynamics",
        clap_features: &["audio-effect\0", "gate\0", "stereo\0", "mono\0"],
        description: "FireStation's Shale: a drum gate with DeBleed, a sidechain input and a MIDI note per hit.\0",
    },
    Export {
        id: "autopitch",
        name: "FreeDAWm Plumb",
        vst3_sub_categories: "Fx|Pitch Shift",
        clap_features: &["audio-effect\0", "pitch-correction\0", "stereo\0", "mono\0"],
        description: "Plumb: real-time pitch correction to a key and scale.\0",
    },
    Export {
        id: "subtractive_synth",
        name: "FreeDAWm Burley",
        vst3_sub_categories: "Instrument|Synth",
        clap_features: &["instrument\0", "synthesizer\0", "stereo\0"],
        description: "Burley: a 16-voice subtractive synthesizer.\0",
    },
    Export {
        id: "fm_synth",
        name: "FreeDAWm Steeple",
        vst3_sub_categories: "Instrument|Synth",
        clap_features: &["instrument\0", "synthesizer\0", "stereo\0"],
        description: "Steeple: a 16-voice, four-operator FM synthesizer.\0",
    },
    Export {
        id: "wavetable_synth",
        name: "FreeDAWm Cicada",
        vst3_sub_categories: "Instrument|Synth",
        clap_features: &["instrument\0", "synthesizer\0", "stereo\0"],
        description: "Cicada: a 16-voice wavetable synthesizer with unison.\0",
    },
    Export {
        id: "sampler",
        name: "FreeDAWm Lift",
        vst3_sub_categories: "Instrument|Sampler",
        clap_features: &["instrument\0", "sampler\0", "stereo\0"],
        description: "Lift: plays one recorded sample across the keyboard.\0",
    },
    Export {
        id: "multisampler",
        name: "FreeDAWm Pantry",
        vst3_sub_categories: "Instrument|Sampler",
        clap_features: &["instrument\0", "sampler\0", "stereo\0"],
        description: "Pantry: plays an instrument recorded note by note.\0",
    },
    Export {
        id: "juke",
        name: "FreeDAWm Juke",
        vst3_sub_categories: "Instrument|Drum",
        clap_features: &["instrument\0", "drum-machine\0", "stereo\0"],
        description: "Juke: a 16-pad drum machine of synthesized voices, with seven extra outputs.\0",
    },
];

impl Export {
    /// The engine's parameter table and description.
    /// The engine's parameter table and description, with the defaults a plug-in starts from
    /// where they differ from FreeDAWm's ([`PLUG_IN_DEFAULTS`]).
    pub fn info(&self) -> Option<&'static PluginInfo> {
        static PLUMB: std::sync::OnceLock<Option<&'static PluginInfo>> = std::sync::OnceLock::new();
        let base = soundcraft_dsp::plugin_info(self.id)?;
        let changes: Vec<&(&str, &str, f32)> = PLUG_IN_DEFAULTS.iter().filter(|(id, _, _)| *id == self.id).collect();
        if changes.is_empty() {
            return Some(base);
        }
        // Only Plumb has one so far; a second engine needs its own cell.
        debug_assert_eq!(self.id, "autopitch");
        *PLUMB.get_or_init(|| {
            let mut params = base.params.to_vec();
            for (_, param, value) in changes {
                params.iter_mut().find(|p| p.id == *param)?.default = *value;
            }
            let mut info = base.clone();
            info.params = Box::leak(params.into_boxed_slice());
            Some(&*Box::leak(Box::new(info)))
        })
    }
}

/// Parameter defaults a plug-in starts from instead of FreeDAWm's: `(engine, parameter, value)`.
/// Plumb's Key follows the song in FreeDAWm; a plug-in has no song, so it starts on C (Major, the
/// Scale's default), shown as such rather than as "Follow the song".
pub const PLUG_IN_DEFAULTS: &[(&str, &str, f32)] = &[("autopitch", "key", 1.0)];

/// The export with this `soundcraft_dsp` id.
pub fn export(id: &str) -> Option<&'static Export> {
    EXPORTS.iter().find(|e| e.id == id)
}

/// Which plug-ins this build exposes, as compiled in from `FREEDAWM_PLUGIN_EXPORT` (a
/// comma-separated list of engine ids, e.g. `fs_comp`): unset or empty means all of them (the
/// `FreeDAWm FireStation` bundle). `cargo xtask plugins` builds one binary per plug-in this way
/// (`FreeDAWm Comp.vst3` exposing only `fs_comp`) plus the bundle; ids are the same in every
/// variant, so a project made with either finds its plug-in.
pub const SELECTION: Option<&str> = option_env!("FREEDAWM_PLUGIN_EXPORT");

/// The exports this build exposes ([`SELECTION`]), in [`EXPORTS`] order.
pub fn exports() -> &'static [Export] {
    static CHOSEN: std::sync::OnceLock<Vec<Export>> = std::sync::OnceLock::new();
    CHOSEN.get_or_init(|| selected(SELECTION.unwrap_or(""))).as_slice()
}

/// The exports a selection string names (all of them for an empty one).
pub fn selected(selection: &str) -> Vec<Export> {
    let ids: Vec<&str> = selection.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    EXPORTS.iter().filter(|e| ids.is_empty() || ids.contains(&e.id)).copied().collect()
}

/// The file name (without extension) of a build exposing `exports`: `FreeDAWm Comp` for one
/// plug-in, `FreeDAWm FireStation` for the bundle.
pub fn bundle_name(exports: &[Export]) -> String {
    match exports {
        [one] => one.name.to_string(),
        _ => "FreeDAWm FireStation".to_string(),
    }
}
