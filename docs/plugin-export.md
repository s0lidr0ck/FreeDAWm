# Exported plug-ins (VST3 and CLAP)

`crates/plugin-export` (`soundcraft-plugin-export`) turns FireStation engines of
`soundcraft-dsp` into real VST3 and CLAP plug-ins that any DAW can load, to share them with
people who do not run FreeDAWm: the current Rust engines, nothing from the original C++. The
pilot exported five: **Comp** (`fs_comp`), **Delay** (`fs_delay`), **Dist** (`fs_dist`),
**Twine** (`fs_twine`) and **Amp** (`fs_amp`). The second group adds the FireStation engines that
have no ties to a FreeDAWm session: **Sat** (`fs_sat`), **Tape** (`fs_tape`), **Filter**
(`fs_filter`), **Reverb** (`fs_reverb`), **ChamberMade** (`fs_chamber`), **Mod** (`fs_mod`),
**Pitch** (`fs_pitch`), **Transient** (`fs_transient`), **Swale** (`fs_swale`), **Sift**
(`fs_sift`), **Manners** (`fs_manners`) and **Vint** (`fs_vint`). The list is `EXPORTS` in
`src/lib.rs` (the CI workflow names them too).

The plug-in side of both formats is written here by hand: no plug-in framework, no SDK files.
The VST3 interfaces are declared in `src/vst3.rs` from the SDK's documented ABI; CLAP uses the
`clap-sys` bindings FreeDAWm's CLAP host already uses. The pilot five open **FreeDAWm's own
editors** inside the DAW (see [Editors](#editors)); the others show the host's generic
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
`FreeDAWm-FireStation-<os>`), each with both formats and the README. It builds 18 variants, each
a relink of the crate after the first full build. GitHub's artifact zips do not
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
  extensions.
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
  host's bypass (`kIsBypass` / `CLAP_PARAM_IS_BYPASS`).
- **Automation, sample-accurate.** The engines take no timed changes themselves, so the shell
  splits a block at each change's offset (VST3 `IParamValueQueue` points, CLAP event times):
  the part before runs with the old value, the rest with the new. A VST3 controller value set
  by the host while processing (`setParamNormalized`) updates what is saved but not the audio,
  which follows the processor's parameter changes, so a late UI echo never pulls automated
  audio back.
- **State**: a versioned little-endian blob (`FDWM`, version 1, the engine id, every parameter by
  its `soundcraft-dsp` id with its value, then the engine's own state, empty for every export (tested),
  which keep nothing beyond their parameters). Unknown parameters are skipped, missing ones
  take their defaults, another plug-in's, a newer version's or a malformed blob is refused. The
  VST3 controller keeps no state of its own. Factory presets exist in `soundcraft-dsp`
  (`plugins::fs::factory_presets`) but are not exposed yet (VST3 program lists / CLAP preset
  discovery).
- **Buses**: stereo in/out; VST3 also mono in/out (CLAP: stereo). Comp, whose `PluginInfo`
  has a sidechain, gets a second (aux, not main) stereo input feeding
  `process_with_sidechain`. A connected but silent sidechain (most hosts feed silence when
  nothing is routed) leaves Comp keyed from its own input, as an unrouted sidechain should
  sound; from the first non-silent key sample after activation, Comp is keyed externally.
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
- **Standalone, without a FreeDAWm session.** None of the exported engines has a sidechain except
  Comp; none follows the song key or the song's chords, uses links between tracks, loop points or
  extra outputs, and none but Amp needs assets (checked against `soundcraft-dsp`: none of the
  others implements `set_asset`, `set_sample`, `follows_song_key`/`set_song_keys`, `set_link`,
  `set_loop` or `extra_outputs`). Tempo sync (Delay, Filter, Reverb's pre-delay, Mod, Swale)
  comes from the host's transport. What does not carry over is display only: the meters and
  analysis curves Manners, Sift, Transient and Vint hand to their FreeDAWm editors
  (`Plugin::analysis`) are not shown until those editors are wired; the sound is the same.
- **Amp's cabinets** work standalone: two of the app's impulse responses
  (`assets/amp-irs`, attributed in `ATTRIBUTION.md`) are compiled into the binary (`src/irs.rs`):
  the Fender Twin response for the four Fender-style amps and the Marshall response for the
  others. The app, by contrast, gives Amp no IR until the user picks one, so with the cabinet set
  to "IR" the plug-in sounds like the app with that IR loaded, and "Built-in" like the app.

## Editors

The editors are the app's own FireStation editors (`soundcraft_ui_egui::editor_kit`, drawn by
`StandaloneEditor` against the `EditorHost` trait), shown in the host's window by
`soundcraft-plugin-window` (egui on wgpu in an X11 / Win32 / Cocoa child window). They are the
`editor` cargo feature (on by default; `xtask` builds without it, as it reads only the export
table). Everything that touches ui-egui is `src/editor.rs`, so moving to a lighter editor
crate is a dependency switch there.

- **Which plug-ins**: `EDITORS` in `src/editor.rs` (Comp, Delay, Dist, Twine, Amp). Adding one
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
- **Meters, readouts and analysis** are published by the audio thread through atomics (running
  peaks, gain reduction, the engine's readouts) and the engine's own lock-free `Analysis`
  handle, the same values FreeDAWm's editors read.
- **Presets**: factory presets as in the app; user presets in FreeDAWm's own preset folder
  (`Presets/<plug-in>` under `$FREEDAWM_CONFIG_DIR`, else `~/.config/freedawm`,
  `~/Library/Application Support/FreeDAWm`, `%APPDATA%\FreeDAWm`), the same files, so presets
  are shared with the app. The current preset name, the editor's state and memory slots are kept
  in the plug-in state (an `FDUI` trailer after the engine state; older states load).
- **Not in the plug-in (yet)**: file dialogs (Amp's "Load IR" says so in the editor's status
  line), editor actions that need a FreeDAWm session, and the editor size/scale are not saved
  (the host's scale is applied on open).
- **Cost**: see the size table in the pull request / report; ui-egui currently links its whole
  dependency tree into the plug-in (a lighter editor crate is being split out).

## Tests

`cargo test -p soundcraft-plugin-export`:

- unit tests (`src/`): id scheme and pinned ids, FNV vectors, `INLINE_UID` layout, struct sizes,
  normalized round trip, text round trip, state round trip and hostile blobs, IR decoding.
- `tests/hosts.rs`: the all-in-one bundle loaded by **FreeDAWm's own VST3 host and CLAP host**;
  for each export: listing (names, vendor, categories, features), parameters (names,
  ranges, defaults, units, labels), and output **bit-identical** to the engine run directly on a
  drum-and-chord signal: defaults, every parameter set plus automation at mid-block offsets,
  state saved and loaded into a new instance, Comp's sidechain, VST3 mono, latency and tail.
- `tests/editors.rs` (needs an X server or `Xvfb`, and Mesa's lavapipe/llvmpipe): FreeDAWm's
  VST3 host and CLAP host open each pilot editor in an X11 parent window; the window is the
  editor's size and shows the drawn editor, the same picture in both formats; an XTEST drag on
  a dial reaches the host as gesture begin, values, end and the audio after it is bit-identical
  to the engine run with the dial's new value; host automation redraws the dial and setting it
  back restores it; 20 open/close cycles per host; three editors open at once, a drag reaching
  only its own plug-in; the other plug-ins offer no editor.
- `tests/single.rs`: builds `FreeDAWm Comp` alone (`FREEDAWM_PLUGIN_EXPORT=fs_comp`, a nested
  cargo build, about a minute and a half), checks it lists only Comp under the bundle's ids and
  sounds the same, then loads the bundle into the same process and runs both side by side.

Validators, run by hand on Linux x64 (not in CI; no SDK file is committed): Steinberg's
`validator` (VST3 SDK, built from source) and `clap-validator` 0.4.1. See the pull request for
the results. Not tried: DAWs themselves (Reaper, Bitwig, Ableton by hand; Logic is AU only).
