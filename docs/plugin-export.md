# Exported plug-ins (VST3 and CLAP)

`crates/plugin-export` (`soundcraft-plugin-export`) turns FireStation engines of
`soundcraft-dsp` into real VST3 and CLAP plug-ins that any DAW can load, to share them with
people who do not run FreeDAWm: the current Rust engines, nothing from the original C++. The
pilot exported five: **Comp** (`fs_comp`), **Delay** (`fs_delay`), **Dist** (`fs_dist`),
**Twine** (`fs_twine`) and **Amp** (`fs_amp`). The second group adds the FireStation engines that
have no ties to a FreeDAWm session: **Sat** (`fs_sat`), **Tape** (`fs_tape`), **Filter**
(`fs_filter`), **Reverb** (`fs_reverb`), **ChamberMade** (`fs_chamber`), **Mod** (`fs_mod`),
**Pitch** (`fs_pitch`), **Transient** (`fs_transient`), **Swale** (`fs_swale`), **Sift**
(`fs_sift`), **Manners** (`fs_manners`) and **Vint** (`fs_vint`). The third group adds
**Rez** (`rez`), **Lull** (`lull`), **Sprawl** (`sprawl`), **Keel** (`keel`), **Heft** (`heft`)
and the meters **Spectrum** (`spectrum`), **Loudness Meter** (`loudness`), **Phase Meter**
(`phase_meter`) and **Tuner** (`tuner`); the fourth the FireStation engines with session ties,
each made to work standalone (see *Standalone* below): **CleanQ** (`fs_cleanq`), **CopyQ**
(`fs_copyq`), **LevelUp** (`fs_levelup`), **Shale** (`fs_shale`), and **Plumb** (`autopitch`).
The fifth group is the instruments: **Burley** (`subtractive_synth`), **Steeple** (`fm_synth`),
**Cicada** (`wavetable_synth`), **Lift** (`sampler`), **Pantry** (`multisampler`) and **Juke**
(`juke`). The list is `EXPORTS` in `src/lib.rs` (the CI workflow names them too).

The plug-in side of both formats is written here by hand: no plug-in framework, no SDK files.
The VST3 interfaces are declared in `src/vst3.rs` from the SDK's documented ABI; CLAP uses the
`clap-sys` bindings FreeDAWm's CLAP host already uses. The 17 FireStation effects,
Rez, Lull, Sprawl, Keel, Heft, Plumb (`autopitch`), Shale, LevelUp, CopyQ, CleanQ and the four meters (Spectrum,
Loudness Meter, Phase Meter, Tuner) open **FreeDAWm's own editors** inside the DAW (see [Editors](#editors)); the others show the host's generic
parameter controls until their editor is wired (one line each, `EDITORS` in `src/editor.rs`).

## Building

```text
cargo xtask plugins [--release] [--out DIR] [--only fs_comp,…,bundle]
```

builds every variant and lays out installable bundles in `DIR` (default
`<target>/plugins/<debug|release>`):

| File | Holds |
|---|---|
| `FreeDAWm Comp.vst3`, `FreeDAWm Comp.clap`, and likewise for every export | one plug-in each: **the main download** |
| `FreeDAWm FireStation.vst3`, `FreeDAWm FireStation.clap` | all of them in one file (secondary) |
| `README.txt` | the collaborators' install notes (`crates/plugin-export/README.md`) |

Every file is the same crate: the build-time variable `FREEDAWM_PLUGIN_EXPORT` (a comma-separated
list of engine ids, compiled in with `option_env!`; unset means all of them) chooses which
plug-ins its factories list. The ids do not depend on the file, so a project saved with the
separate files opens with the bundle and the other way round. Two of the files in one DAW
process do not collide: each is its own shared library (its own statics, only the format entry
points exported: `GetPluginFactory`, the module entry/exit functions, `clap_entry`), and the
test `tests/single.rs` loads a single-plug-in file and the bundle into one process and runs
both. Installing a single file *and* the bundle makes a DAW list that plug-in twice (same id),
which the README warns against.

Bundle layouts (per the VST3 SDK and CLAP conventions):

- Windows: `X.vst3/Contents/x86_64-win/X.vst3` (the DLL), `X.clap` (the DLL).
- macOS: `X.vst3/Contents/MacOS/X` + `Info.plist` + `PkgInfo`; `X.clap` the same shape; both
  signed ad hoc (`codesign --force --sign -`) by the xtask. Not notarised: a downloaded copy may
  need `xattr -dr com.apple.quarantine` (in the README).
- Linux: `X.vst3/Contents/x86_64-linux/X.so`, `X.clap` (the `.so`).
- Every VST3 bundle carries `Contents/Resources/moduleinfo.json` (classes, ids, categories), so
  hosts that read it need not load the binary to scan.

`.github/workflows/plugins.yml` (run by hand: Actions › Plug-ins) builds Windows x64, macOS arm64
and Linux x64 and uploads each plug-in as its own artifact (`FreeDAWm-Comp-windows-x64`, …,
`FreeDAWm-FireStation-<os>`; a name with spaces gets hyphens: `FreeDAWm-Loudness-Meter-<os>`),
each with both formats and the README. It builds 38 variants, each a relink of the crate after
the first full build. GitHub's artifact zips do not
keep file modes; loading a plug-in does not need the executable bit.

Each binary is about 12 MB (debug-info free): `soundcraft_dsp::create` reaches every engine, so
all of them link in. Trimming that is possible later (a per-engine constructor).

## Identifiers (never change once shared)

Defined and documented in `src/ids.rs`, pinned by `ids::tests::released_ids_are_pinned`:

- **CLAP plug-in id**: `com.freedawm.<engine id>`, e.g. `com.freedawm.fs_comp`.
- **VST3 class id** (16 bytes): two 64-bit FNV-1a hashes of `com.freedawm.vst3.<engine id>` (the
  standard basis, and the basis XOR `0x9E3779B97F4A7C15`), as the four words of `INLINE_UID`
  (`hi(h1) lo(h1) hi(h2) lo(h2)`), laid out per platform as the SDK does (COM order on Windows).
  Text form, e.g. Comp: `0154864E4C93E4EE6B0B7F5DAAF1961D`.
- **Parameter id** (VST3 `ParamID` and CLAP `clap_id`): 32-bit FNV-1a of the engine's parameter
  id (`ParamInfo::id`, e.g. `threshold`), top bit cleared. Unique per plug-in (checked when an
  instance is made, and by tests). Renaming a parameter in `soundcraft-dsp` changes its id and
  breaks saved automation for it: don't, for exported engines.

## What the shell does

`src/core.rs` is format-agnostic; `src/vst3.rs` and `src/clap.rs` are the C ABI (the only places
with `unsafe`, each block with its `// SAFETY:` note; every exported function runs under
`catch_unwind`, a panic makes the instance silent until it is activated again).

- **Model.** VST3: one *single-component* object per instance (component, audio processor,
  edit controller and `IProcessContextRequirements` at once, like the SDK's
  `SingleComponentEffect`). With no editor in another process there is nothing to gain from the
  split model's messaging; hosts query the component for `IEditController` first. CLAP: one
  plug-in object with the `params`, `state`, `audio-ports`, `latency`, `tail` and `render`
  extensions, and `note-ports` for a plug-in with a MIDI output (Shale).
- **Engine lifetime.** Activation (`setActive(true)` / `activate`) makes a fresh engine
  (`soundcraft_dsp::create`), prepares it for the host's sample rate, largest block and channel
  count, gives Amp its impulse responses, and sets every parameter that differs from the
  engine's own value, in parameter order. Sample-rate and block-size changes arrive as a new
  activation, as both formats require.
- **Parameters** come from `PluginInfo::params`: name, range, default, unit label, and for VST3
  a normalized 0..1 value (the parameter's taper; toggles and lists as steps, lists flagged
  `kIsList`) whose round trip to the plain value is exact to the bit (tested over every
  parameter's range); CLAP gets plain values, with toggles and lists stepped (lists as enums) and
  the parameter group as its `module`. Value → text is FreeDAWm's own formatting
  (`ParamInfo::format`); text → value reads list labels, On/Off, or the number (searching the
  displayed values for parameters with custom displays). Each engine's own `bypass` switch is the
  host's bypass (`kIsBypass` / `CLAP_PARAM_IS_BYPASS`). Only the FireStation engines (`fs_*`)
  have one; the shell adds none for the others (Rez, Lull, Sprawl, Keel, Heft, the meters,
  Plumb), whose hosts bypass them with their own switch (a parameter the engine lacks would be
  saved and automated with no sound behind it).
- **Automation, sample-accurate.** The engines take no timed changes themselves, so the shell
  splits a block at each change's offset (VST3 `IParamValueQueue` points, CLAP event times):
  the part before runs with the old value, the rest with the new. A VST3 controller value set
  by the host while processing (`setParamNormalized`) updates what is saved but not the audio,
  which follows the processor's parameter changes, so a late UI echo never pulls automated
  audio back.
- **State**: a versioned little-endian blob (`FDWM`, version 1, the engine id, every parameter by
  its `soundcraft-dsp` id with its value, then the engine's own state). Only CleanQ (its ceiling,
  `CeilingState`) and CopyQ (its targets and source, `CopyQState`) keep anything beyond their
  parameters (tested). The shell keeps the authoritative copy of that state (`Shared`): a blob
  loaded while processing reaches the engine as the app hands it over, prepared off the audio
  thread (`soundcraft_dsp::prepare_state` → `set_prepared_state`, taken with a `try_lock` in
  `process`), and on the next activation through `load_state`; saving never asks the live engine
  (the app does not either: the session is the source of truth there). The future editor changes
  it with `Shared::set_engine_state`. Unknown parameters are skipped, missing ones take their
  defaults, another plug-in's, a newer version's or a malformed blob is refused. The VST3
  controller keeps no state of its own. Factory presets exist in `soundcraft-dsp`
  (`plugins::fs::factory_presets`) but are not exposed yet (VST3 program lists / CLAP preset
  discovery).
- **Buses**: stereo in/out; VST3 also mono in/out (CLAP: stereo). Every plug-in whose
  `PluginInfo` has a sidechain (Comp, Rez, Lull, CleanQ, Shale) gets a second (aux, not main)
  stereo input feeding `process_with_sidechain`. A connected but silent sidechain (most hosts
  feed silence when nothing is routed) sounds as with no key at all (`None`), as an unrouted
  sidechain should; from the first non-silent key sample after activation the key is passed on
  (tested for each: keyed and silent-key output bit-identical to the engine with and without
  the key). Each engine decides what it does with a key (Lull's Key: Trigger, Shale's Trigger
  From: Sidechain, CleanQ's per-band Key switch).
- **Instruments** (`PluginInfo::is_instrument`): no audio input; a VST3 event input bus ("MIDI
  In", no `IMidiMapping`) and a CLAP note input port (dialects CLAP and MIDI, preferring CLAP).
  Notes become MIDI 1.0 messages (`Plugin::midi_raw`, which keeps the channel) queued at their
  sample offsets and handed to the engine with the parameter changes' block splitting: each
  stretch's messages just before the engine runs it, as offsets within it. VST3: note on/off,
  poly pressure, and `LegacyMIDICCOutEvent` (controllers, channel pressure, pitch bend: some
  hosts send those as input; without `IMidiMapping` a VST3 host that maps controllers to
  parameters has nothing to map them to, so VST3 versions effectively take notes only). CLAP:
  note on/off/choke events and `CLAP_EVENT_MIDI` channel messages (controllers, bend, pressure,
  program change). A note on at velocity 0 is sent as velocity 1 (MIDI would read it as a note
  off). 4096 messages a block; more are dropped.
- **Extra outputs** (`Plugin::extra_outputs`: Juke's "Out 2" .. "Out 8"): extra stereo output
  buses (VST3 aux, inactive by default) / output ports (CLAP), filled from `read_output` after
  every stretch. Which ones the engine sends to (`set_outputs_taken`) follows the VST3 buses the
  host activates; a CLAP host hands over every port, so all are taken. A pad set to an output
  that is not taken plays through the main output, as in the app.
- **MIDI out** (Shale, `PluginInfo::midi_out`): what the engine pushes to `Plugin::midi_out`
  each block goes out at its sample offset, on a VST3 event output bus ("MIDI Out": note on/off
  as note events, poly pressure, controllers / channel pressure / pitch bend as
  `LegacyMIDICCOutEvent`) and a CLAP note output port (dialects CLAP and MIDI, preferring CLAP:
  notes as `CLAP_EVENT_NOTE_ON/OFF`, anything else as `CLAP_EVENT_MIDI`). The engine's output
  ring is drained into a buffer made at activation (1024 events a block); nothing allocates.
- **Actions** (`Plugin::action`: Loudness's and Phase Meter's reset, CopyQ's reset measure,
  LevelUp's reset delivery) are not parameters: `Shared::request_action(name)` queues one for the
  next block, for the editor to call.
- **Latency and tail** are reported from the engine (`latency()`, `tail_samples()`). When the
  latency changes, CLAP asks the host to restart (`request_restart`, from the audio thread);
  VST3 calls `restartComponent(kLatencyChanged)` from the next controller call on the host's
  UI thread (never from `process`).
- **Transport** (tempo-synced Delay): VST3 `ProcessContext` (tempo, time signature, play state,
  position, only from the fields flagged valid) and the CLAP transport become a `Transport` for
  `set_transport` every block. **Offline** rendering (VST3 `kOffline`, CLAP `render`) reaches the
  engine's `set_offline` at the next activation.
- **Bad numbers**: a NaN or infinity an engine produces goes out as silence and the engine is
  reset (finite output is passed untouched, so the bit-identical tests hold). Found with
  clap-validator: Comp with some settings and a white-noise sidechain produces NaN inside
  `soundcraft-dsp` itself, so FreeDAWm's own sidechain path has the same issue.
- **Real time**: `process` never allocates, locks or panics (buffers and the change queue are
  made at activation; the queue holds 4096 changes a block, more are dropped), and runs under
  flush-to-zero / denormals-are-zero (`soundcraft_sysmem::FlushDenormals`), as FreeDAWm's own
  audio threads do.
- **Standalone, without a FreeDAWm session.** Tempo sync (Delay, Filter, Reverb's pre-delay, Mod,
  Swale) comes from the host's transport. The session ties, and what each export does without
  them (the shell never calls `set_link`, `set_song_keys`, `set_asset` but for Amp, `set_sample`
  or `set_loop`; none of groups 1 to 4 has `extra_outputs`):

  | Plug-in | Needs from a FreeDAWm session | Standalone |
  |---|---|---|
  | every export with an editor display (Manners, Sift, Transient, Vint, Rez, CleanQ, CopyQ, LevelUp, Shale, Plumb, the four meters) | its `Plugin::analysis` / `readouts`, shown by its editor | shown in the plug-in's editor, published from the audio thread through the shared store ; the sound is the same |
  | Spectrum, Loudness Meter, Phase Meter, Tuner | (meters: their value is the readout) | pass the audio through untouched (Tuner: or mutes it, its Mute switch); show nothing yet; Loudness's and Phase Meter's Reset are actions for the editor |
  | Plumb (`autopitch`) | the song's Key ruler (`follows_song_key`, `set_song_keys`) | its own **Key** (13 choices) and **Scale** parameters; Key = "Follow the song" (the default) has no song to follow and corrects to C in the chosen Scale. Choose a key on the plug-in |
  | CopyQ | link groups (`set_link`: one track's measurement matched on others) | unlinked: works as a single module on its own measurement and its saved targets (its own state, saved in the blob). Its editor sets the targets (`mix.module_copyq`, done in the plug-in: written into its state) and measures profiles from a file or a factory slope (`mix.copyq_measure`); measuring the edit selection, Freeze and Send to CleanQ need a session and say so |
  | LevelUp | the IN/OUT pair through a link group; reference tracks (`set_asset` `ref0`..`ref3`, decoded by the app from session audio) | unlinked: an instance with Role IN or OUT behaves as Off (no pair); reference tracks load from a file in its editor (decoded, resampled and measured on the editor's thread as the app's `mix.module_reference` does, handed over as `ref0`..`ref3`, the paths kept in the `FDAS` state section) |
  | Shale | link groups (bleed handling across a kit) | unlinked: each instance gates on its own (sidechain and MIDI out work) |
  | CleanQ | its ceiling, edited in its editor (session state) | works from the ceiling in the plug-in's state (saved in the blob); the editor will set it |
  | Amp | impulse responses chosen in the app | two of the app's IRs compiled in (see below); the editor's Load IR… loads a file per amp |
  | Burley, Steeple | — | everything (sounds come from code) |
  | Cicada | a user wavetable drawn in its editor (`set_asset`, prepared) | its thirteen built-in banks, or a user table imported from a file in its window (fixed frames) |
  | Lift | the sample (`set_sample`, session audio) | the sample loaded from a file in its window (silent until one is) |
  | Pantry | the instrument's samples (`set_asset`, session audio or library) | samples loaded from files named by note and velocity (silent until then) |
  | Juke | pad samples (`set_asset` `p{pad}.v{layer}.r{robin}`): imported files, or the app's rendered starter kits (`soundcraft-engine`'s `juke_kits`, rendered from Juke's own synth voices into session audio) | its synthesized voices on every pad; pad samples loaded from files in its window; the rendered starter kits not yet (rendered in `soundcraft-engine`). |
  | VST3 instruments | controllers and pitch bend (the app's MIDI) | notes only (no `IMidiMapping`); CLAP takes them all |

  Making instances of one plug-in file share a link group (chosen by a parameter, through a
  process-wide slab) was considered and not built: it needs a registry shared between instances
  that a DAW may run on different threads, sample rates and block sizes, and a link role that
  orders their processing, which a DAW does not guarantee.
- **Amp's cabinets** work standalone: two of the app's impulse responses
  (`assets/amp-irs`, attributed in `ATTRIBUTION.md`) are compiled into the binary (`src/irs.rs`):
  the Fender Twin response for the four Fender-style amps and the Marshall response for the
  others. The app, by contrast, gives Amp no IR until the user picks one, so with the cabinet set
  to "IR" the plug-in sounds like the app with that IR loaded, and "Built-in" like the app.

## Editors

The editors are the app's own FireStation editors (`soundcraft_editors::editor_kit`, drawn by
`StandaloneEditor` against the `EditorHost` trait), shown in the host's window by
`soundcraft-plugin-window` (egui on wgpu in an X11 / Win32 / Cocoa child window). They are the
`editor` cargo feature (on by default; `xtask` builds without it, as it reads only the export
table). They come from `soundcraft-editors` (the editors split out of the app's UI crate,
without the app's engine, playback, networking or ML); everything that touches it is
`src/editor.rs`.

- **Which plug-ins**: `EDITORS` in `src/editor.rs` (31 plug-ins: the 17 FireStation effects, Rez, Lull, Sprawl, Keel, Heft, Spectrum, Loudness
  Meter, Phase Meter, Tuner, Plumb, Shale, LevelUp, CopyQ, CleanQ). Adding one
  whose editor is on `EditorHost` is one line there; the others return no view (VST3
  `createView` gives null, CLAP has no `gui` extension) and hosts show generic controls.
- **VST3**: `IEditController::createView("editor")` returns an `IPlugView` (with
  `IPlugViewContentScaleSupport`): `attached` with the platform's parent (`HWND`, `NSView`,
  `X11EmbedWindowID`), `removed`, `getSize`/`onSize`/`checkSizeConstraint` (the editor's own
  size; `canResize` is false, an editor whose size follows a parameter, as Dist's does, asks
  through `IPlugFrame::resizeView`), `setContentScaleFactor` (Windows/Linux; macOS uses points).
  On Linux the view needs the frame's `IRunLoop`: it registers a 16 ms timer and the window's
  X connection fd and draws from them (no thread of its own, as hosts require).
- **CLAP**: `clap.gui`, embedded only (`is_api_supported` true for the platform's API with
  `is_floating` false), `set_parent`, `set_scale` (not on macOS), `get_size`,
  `can_resize` false, `adjust_size`/`set_size` to the editor's size, `show`/`hide`. On Linux it
  uses the host's `clap.timer-support` and `clap.posix-fd-support` (without timer support the
  window draws from a thread of its own).
- **Edits**: a dial drag is a gesture. VST3: `IComponentHandler::beginEdit` / `performEdit` /
  `endEdit` (normalized) and `IComponentHandler2::setDirty`. CLAP: `CLAP_EVENT_PARAM_GESTURE_BEGIN`,
  `CLAP_EVENT_PARAM_VALUE`, `CLAP_EVENT_PARAM_GESTURE_END` from a lock-free queue (editor →
  `process` or `params.flush`), with `request_flush`. The engine gets the value from the shared
  parameter store (atomics), read at the next block start: the audio thread never locks or
  allocates for it. Host automation and host-side changes land in the same store and the editor
  reads it every frame, so dials follow automation.
- **Editor actions** (a meter's Reset, …) go to the engine through `Shared::request_action`
  and run before its next block. The editor's own bypass (Plumb's header) is the plug-in's
  `bypass` parameter, one host-recorded edit; engines without one ignore it. Cross-track links
  (Shale's Kit Link) show inactive (`links()` is false).
- **Meters, readouts and analysis** are published by the audio thread through atomics (running
  peaks, gain reduction, the engine's readouts) and the engine's own lock-free `Analysis`
  handle, the same values FreeDAWm's editors read.
- **Presets**: factory presets as in the app; user presets in FreeDAWm's own preset folder
  (`Presets/<plug-in>` under `$FREEDAWM_CONFIG_DIR`, else `~/.config/freedawm`,
  `~/Library/Application Support/FreeDAWm`, `%APPDATA%\FreeDAWm`), the same files, so presets
  are shared with the app. The current preset name, the editor's state and memory slots are kept
  in the plug-in state (an `FDUI` trailer after the engine state; older states load).
- **Module state.** For engines whose own state is the module's (CopyQ, CleanQ), the editor's
  `Insert::state` is that state and `set_state` hands it to the engine
  (`Shared::set_engine_state`, made ready off the audio thread); other editors keep their UI
  state there (the `FDUI` trailer).
- **CleanQ** edits its guides and ceiling in its own state (`mix.module_guides`,
  `mix.module_ceiling` with `points` or `learn`, and the plain `mix.module_state`, done in the
  plug-in as `crates/engine/src/cmd/module_ceiling.rs` does them); its Learn → Auto Generate
  writes the ceiling the same way. Undo is the host's (the editor's own Undo is not drawn).
- **Files.** The editors' open dialogs are `rfd`'s, as in the app (modal on the editor's
  thread; on Linux the desktop portal through a `dlopen`ed libdbus, else zenity; with neither
  the status line says so). Amp's Load IR… decodes the file there (`irs::user_impulse`, any
  format FreeDAWm reads, first channel, `ImpulseAsset` at the engine's rate, as `mix.module_ir`
  does), hands it to the audio thread (`Shared::set_user_asset`: a pending list taken with
  `try_lock` before the next block; every asset the engine was handed stays held by `Shared`,
  so the audio thread never frees one) and turns that amp's Cabinet to IR as one host-recorded
  edit. The paths are kept in the state (an `FDAS` section after the `FDUI` trailer; older
  states load) and loaded again on restore and on every activation; a missing file keeps its
  path and the built-in cabinet plays.
- **Instruments**: the six (Burley, Steeple, Cicada, Lift, Pantry, Juke) open their FreeDAWm
  windows (`soundcraft_editors::instruments`, drawn against `InstrumentHost`; sizes from
  `instruments::size`). Their parameter edits are gestures as above. A sample (Lift, key
  `sample`, handed with `set_sample`), notes named by note and velocity (Pantry: `Piano C3
  v95.wav`, `060_C3_v095_rr1.wav`, as FreeDAWm's Import reads them), a pad cell's sample (Juke,
  `p{pad}.v{layer}.r{robin}`) or a user wavetable (Cicada: fixed frames, the size from a `clm`
  chunk or guessed) is picked in the window or dropped on it, decoded on a thread of its own
  (`src/assets.rs`, `soundcraft-audio-io`) and goes the same way as Amp's IRs
  (`Shared::set_user_asset`, the `FDAS` paths, restore and activation; a cleared slot is emptied
  in the engine). Samples play at their own rate. Drag-and-drop works where the plug-in window
  delivers dropped files (`soundcraft-plugin-window` does not yet on any OS, so for now: file
  pick). Not in the plug-in: the modulation matrix and macros (the synths play without them),
  Juke's step sequencer, kit folders, drum-take import, starter/recorded kits and kit presets,
  Lift's recording from a selection and sample edits, Pantry's Library save/load.
- **Not in the plug-in (yet)**: editor actions that need a FreeDAWm session, and the editor
  size/scale are not saved (the host's scale is applied on open).

## Tests

`cargo test -p soundcraft-plugin-export`:

- unit tests (`src/`): id scheme and pinned ids, FNV vectors, `INLINE_UID` layout, struct sizes,
  normalized round trip, text round trip, state round trip and hostile blobs, IR decoding.
- `tests/hosts.rs`: the all-in-one bundle loaded by **FreeDAWm's own VST3 host and CLAP host**;
  for each export: listing (names, vendor, categories, features), parameters (names,
  ranges, defaults, units, labels), and output **bit-identical** to the engine run directly on a
  drum-and-chord signal: defaults, every parameter set plus automation at mid-block offsets
  (a meter's output equals its input instead), state saved and loaded into a new instance,
  every sidechain (keyed and silent key), CleanQ's and CopyQ's own state in the blob (also saved
  while processing), Shale's MIDI notes received by both hosts at the engine's offsets, VST3
  mono, latency and tail. Reference runs use flush-to-zero, as the shell and the app do.
  Instruments: each plays a fixed set of notes (chords with releases; Juke's drum hits) at
  offsets that are not block edges, through both hosts, bit-identical to the engine given the
  same messages at the same offsets (and different from it a few frames later), with any audio
  input ignored; CLAP pitch bend and controllers; Juke's pads on Out 2 and Out 8 bit-identical
  to the engine's own extra outputs. Lift and Pantry are checked silent.
- `tests/editors.rs` (needs an X server or `Xvfb`, and Mesa's lavapipe/llvmpipe): FreeDAWm's
  VST3 host and CLAP host open each editor in `EDITORS` in an X11 parent window; the window is the
  editor's size and shows the drawn editor, the same picture in both formats; an XTEST drag on
  a dial reaches the host as gesture begin, values, end and the audio after it is bit-identical
  to the engine run with the dial's new value; host automation redraws the dial and setting it
  back restores it (after the live displays settle); the four meters' displays follow the audio
  they hear and their audio is the engine's; 20 open/close cycles per host; three editors open at once, a drag reaching
  only its own plug-in; the other plug-ins offer no editor.
- `tests/single.rs`: builds `FreeDAWm Comp` alone (`FREEDAWM_PLUGIN_EXPORT=fs_comp`, a nested
  cargo build, about a minute and a half), checks it lists only Comp under the bundle's ids and
  sounds the same, then loads the bundle into the same process and runs both side by side.

Validators, run by hand on Linux x64 (not in CI; no SDK file is committed): Steinberg's
`validator` (VST3 SDK, built from source) and `clap-validator` 0.4.1. See the pull request for
the results. Not tried: DAWs themselves (Reaper, Bitwig, Ableton by hand; Logic is AU only).
