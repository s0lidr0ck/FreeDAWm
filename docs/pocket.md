# FreeDAWm Pocket (phone test app)

Pocket is a small, separate web app for a phone browser (target: Chrome on Android, portrait and
landscape). It is **not** the desktop DAW in a browser: that build stays removed. It plays the
built-in synths **Burley**, **Cicada** and **Steeple** with their factory presets from an
on-screen keyboard, and shows what the phone does with them. Its job in this first step is to
answer two questions before any more is built: how long the delay is between touching a key and
hearing it, and whether the phone's processor keeps up with the synths.

What it has:

- a **Tap to start** screen (browsers only allow sound after a touch);
- the synth running in the browser's real-time audio thread (an AudioWorklet), the same synth
  code and factory presets as the desktop, followed by a safety limiter (ceiling −1 dBFS, no
  added delay) so big chords cannot go past full scale;
- **one header row**: the synth as a chip (tap it to choose Burley, Cicada or Steeple; each keeps
  its own last preset), ‹ the preset's name › (tap the name to open the **preset browser**),
  **Edit** (the **quick-edit** sliders) and **⋯**, the menu;
- **one transport row** (play, record, tempo, length, click, Roll/Keys: see the pattern below);
- a multi-touch keyboard filling the rest of the screen, the **honeycomb** by default (below), or
  the earlier piano strip; small **− / +** octave buttons sit in its top corners, with its range
  under the −;
- the **⋯ menu** (a sheet) holds what is rarely needed: the title and version, **Keys: Honeycomb |
  Piano** (remembered), **Full screen** (where the browser offers it: it hides the browser's bar),
  and the readout (below) with **Reset counts**;
- "Add to Home screen" support: a web-app manifest (name, dark theme colour, standalone display,
  an icon drawn for the app), so the home-screen icon opens Pocket without the browser's bar
  (it still needs the network: no offline copy yet);
- the screen kept awake while it is open (Screen Wake Lock, where the browser has it);
- ideas of up to eight **layers**: synth layers with their own patterns, and **audio layers**
  recorded from the microphone and looped with the pattern (below), all sent to the desktop as
  one session with **⋯ › Send to FreeDAWm**.

Note names are the desktop's everywhere (keys, roll, range): middle C (60) is **C3**. One function
makes them (`note_name` in `apps/pocket/src/keys.rs`, using the desktop's own), so they can be
switched to "middle C = C4" in one place if wanted.

### The honeycomb keyboard

Hexagonal keys in **banks**. A bank is two interlocking lines of hexagons: the naturals C D E F G
A B C … on the lower line, light; the sharps above, dark, each nestled between its two naturals.
There is no hexagon where a piano has no black key (between E and F, and B and C), so the piano's
pattern is still there. The Cs are labelled with their octave (middle C = C3); held keys light up
blue. Every other bank is tinted a little cooler and the banks have a little space between them,
so a tall stack reads as separate rows.

- **Portrait:** each bank is one octave and its top C across the width, which sets the size of
  the hexagons; the banks stack up the screen, one octave apart, as many as fit (up to five): on
  a 390–412 px wide phone five banks, C1 to C6, hexagons about 46–50 px (7–8 mm) wide. When there
  is height to spare the hexagons are stretched upwards a little (up to 1.4×) and the keyboard
  sits at the bottom, near the thumbs.
- **Landscape:** the header and the transport share one row at the top and the keys get the
  rest: two banks, the hexagons as large as the height allows (but at least an octave across),
  and as many naturals across as fit the width, starting on C (not necessarily whole octaves);
  the upper bank is the same span one octave higher. On phones with the browser's bar showing
  (800×330, 844×390, 915×412) the hexagons are about 70–90 px (11–14 mm) wide, about half as big
  again as in portrait, and a bank runs past its octave as far as the width allows; full screen
  gives a little more.

− / + move every bank by an octave. A touch plays the hexagon whose centre is nearest,
so every point of the keyboard plays a key (the gaps where a sharp is missing, or between banks,
go to the nearest neighbour). Each finger plays one key; a finger sliding across the keys plays
each hexagon it enters (glissando); two fingers on the same note (the C at a junction is on both
banks) sound it once. A finger never plays two keys at once: on hexagons this small that would
mostly give unwanted notes.

The geometry is in `apps/pocket/src/honey.rs`, plain Rust with its tests; the page only draws the
hexagons it is given.

No full synth editors, no audio recording, no saving of sounds yet.

### The pattern and the piano roll

One looping pattern of notes, played by the current synth (changing synth or preset keeps the
pattern: it is the notes, not the sound).

**The transport bar** (above the keys; at the top of the keys' side in landscape):

- **▶ / ■** plays the pattern from its start, round and round, and stops it. Notes are placed on
  their exact samples inside the audio thread (`apps/pocket/src/sched.rs`), never by the page's
  timers, so busy screens do not shift them. Every note still sounding is let go at the loop's
  end and on Stop.
- **●** records what you play on the keys into the pattern while it plays (overdub: nothing is
  replaced). From stopped it counts in one bar with the click (the count shows big on the roll),
  then records. Your notes are written as early as the output's reported delay, because you play
  to what you hear. With **Q-rec** on (the default) each recorded note's start goes to the
  nearest grid line.
- the tempo (40–240; type it, or **Tap** it a few times), the length (1, 2, 4 or 8 bars of 4/4),
  **Click** (a metronome on the beats, higher on each bar's first), and **Roll / Keys** to show or
  hide the piano roll.

**The piano roll** (Roll): time runs left to right with bar numbers, beats and the grid; pitch
runs up, the rows of black and white keys clearly shaded apart, and the pitch strip at the left
(every C labelled with its octave, the other white keys with their letter when the rows are tall
enough) sounds a pitch while you hold it. It opens (and **Fit** returns to) about an octave and a
half of rows, at least 16 px each, centred on the notes, or on the keys' range when the pattern is
empty; pinch to show more or fewer. In portrait the roll takes the screen under the three control
rows (header, transport, roll tools) and two banks of keys stay below it; in landscape it takes
the keys' place.

| Gesture | What it does |
|---|---|
| tap an empty place | adds a note there, one grid step long, and plays it (on the finger lifting, so a scroll never adds one) |
| tap a note | selects it and plays it; its velocity slider appears under the roll |
| double-tap a note | deletes it |
| drag a note | moves it in time (on the grid) and pitch; you hear the pitch as it changes |
| drag a note's right end (a grip shows on the selected note) | changes its length |
| drag empty space | scrolls |
| pinch | zooms: spread sideways for time, up-and-down for the pitch rows |
| pitch strip | hold to hear a pitch; slide to play up and down |

The roll's tool row: the **grid** (1/4, 1/8, 1/16, 1/32 and the triplets 1/4T, 1/8T, 1/16T), **Snap**
(on by default; off places notes where the finger is), **↶ ↷** undo and redo (every
add, move, length change, delete, velocity change, recorded note and clear is one step), **Del**
(deletes the selected note) and **⋯**, holding **Quantize recording** (Q-rec), **Tap tempo**, **Fit**
(the whole pattern across the width and its notes' pitches down the height; it also turns the
playhead-following back on) and **Clear pattern** (asks: tap it again within three seconds). While playing the roll scrolls to follow the playhead, unless you
have scrolled or zoomed it yourself.

The pattern, its tempo, length and grid are kept in the browser on this phone and come back after
a reload. The notes are the desktop's own MIDI notes (`soundcraft_midi::Note`: start and length in
ticks at 960 per beat, pitch, velocity), stored in the same JSON form as a desktop MIDI clip's
notes.

### Layers

An idea holds up to **8 layers**. Each layer is its own sound (a synth, a preset and the
quick-edit changes over it) with its own notes, its volume, mute and solo, and a colour from the
desktop's track palette (the one a new desktop track would get), so a layer looks like the track
it becomes. All layers share the pattern's length and tempo and play together; the audio thread
mixes them and the safety limiter works on the sum.

- The header's first button is the **selected layer**: its colour, its synth, and which of how
  many (`2/3`). Tap it for the **Layers** sheet: a row per layer (tap the name to select it; **M**
  mute, **S** solo, a volume slider, **⧉** duplicate, **✕** delete, which asks), **+ Add layer**
  (the current synth's first preset) and **Synth of this layer…**.
- In the keys view (portrait) a strip of layer chips sits above the transport: tap one to select
  it (hold it for the Layers sheet), **+** to add one. The roll view leaves it out, to keep three
  rows above the roll.
- The keys, the roll, the preset browser, Edit and Record all act on the selected layer. The roll
  shows the other layers' notes faintly behind the selected layer's, in their colours (**⋯ › Show
  other layers** turns that off).
- Each layer's synth is made once and kept while the layer lives, so selecting another layer
  never rebuilds anything, and a preset on the same synth is loaded into the synth already there
  (Cicada no longer rebuilds its wavetables for that).
- Two guards keep the sound from breaking up: a layer sounds at most **8 notes** at once, and
  the whole idea at most a budget weighted by what each synth's note costs: 48 Burley notes, 32
  Cicada notes or 8 Steeple notes (mixed layers share it). Notes past either are not started.
  Measured in headless Chrome on a desktop processor with an eight-note chord held on every layer,
  before the budget: Burley 10% of the audio time (4 layers) and 21% (8), Cicada 19% and 31%,
  Steeple 71% and 128% (it could not keep up). A phone is slower, so the budget is set to about a
  sixth of the time here.

### Audio layers: recording from the microphone

A layer can also be an **audio layer**: something recorded through the phone's microphone,
looping with the pattern. **+** in the layer strip offers **+ Synth** or **+ Audio** (the Layers
sheet has both buttons). An audio layer has a name, a colour, volume, mute and solo like the
others and counts toward the eight. Its take is one loop long; if the pattern is made longer
later, the take is padded with silence, and if shorter, only its start plays (trim to the loop).

With an audio layer selected, its pane takes the place of the keys and the roll:

- an input **level meter** with a **CLIP** light (lit for two seconds after the input reached
  full scale), **Mic** (opens or closes the microphone; it opens by itself when the browser
  already allows it), **Calibrate** and **Monitor**;
- the take as a **waveform** over the loop, bars and beats marked, with the playhead;
- **Nudge** (−/+ 2 ms a tap) and **Gain** (−24 to +12 dB) for the take, the layer's **name**,
  and the **take list** (the one playing and earlier ones to pick from);
- **Mute other layers while recording**, and a warning when it is off and other layers would be
  heard: "Use headphones, or the other layers will be recorded too."

**Recording.** Press ● on an audio layer. From stopped: a bar of count-in clicks, then the
pattern plays and recording runs **until Stop** (■, or ● again). Every **whole pass** of the loop
is a take; a pass cut short by Stop is dropped. The **last whole pass becomes the layer's take**;
the earlier passes of that recording, and the take the layer had before, go to the take list,
newest first, eight takes in all (the oldest go when there are more; their audio is freed). A
recording that gives no whole pass (stopped in the count-in, say) keeps nothing, and the take
the layer had stays. ● while the pattern is already playing starts recording at once (its first
whole pass starts at the next loop start). The layer being recorded is not heard meanwhile.
Per recording at most about two minutes of passes are kept (six million samples), the newest.

The microphone is opened with echo cancellation, noise suppression and automatic gain **off**
(they change the sound and its timing), mono, at the sound's own rate, and read in the audio
thread (the worklet's input), never with MediaRecorder. **Monitor** passes the microphone to the
output (off by default): on the speaker that howls, and with any output it is late by the round
trip, so it is for headphones only, and says so.

**Lining up (delay compensation).** What the microphone hears comes back later than what was
played: the output's delay, the air, the input's delay (the *round trip*). The audio thread
stamps every block of input with the sample clock of the output block rendered with it, so a
sound played at clock *c* is heard back at *c + round trip*; the recording is moved back by the
round trip before it is cut into passes. The round trip used is:

1. **Calibrated** where it has been measured: **Calibrate** plays six short noise bursts through
   the speaker, records them, and finds the round trip by cross-correlation (the lag, up to
   450 ms, where all six line up best; it says when it cannot hear them, or when the result is
   not clear). It is kept per output route (the browser's output device id and its reported
   output delay, which is all a page can see of the route). **It only works on the speaker:**
   headphones do not reach the microphone.
2. Otherwise **estimated** from what the browser reports: its base and output delay, plus the
   microphone's input delay where the browser reports one.
3. Then the take's **Nudge**, by ear, for headphones and Bluetooth (whose delay the estimate
   often gets wrong and calibration cannot measure). The nudge never changes the stored audio:
   the take plays shifted round the loop, and is exported the same way.

**Kept on the phone.** Takes are stored in the browser's private storage (its origin private file
system where it has one, else IndexedDB), one file per take, as part of the idea: they survive
reloads, and deleting an idea or a layer frees the audio nothing else holds (copies of a layer
share their takes). **⋯ › Storage** shows how much Pocket uses and whether the browser has agreed
to keep it (Pocket asks for persistent storage after the first take). Errors say what happened:
microphone refused (and where to allow it), no microphone, microphone busy, a page that is not
secure (https), storage full; a failed recording or save never touches the take the layer had.

Left out for now: editing a take beyond nudge, gain and the loop's own trim (no cutting, fades,
or moving within the loop), deleting single takes from the list, stereo, recording more than one
layer at once, and punching in.

### Ideas

An **idea** is what you are working on: its pattern (or layers), tempo, length, grid, and each
layer's sound with its quick-edit changes. The **⋯** menu keeps several: the current idea's name
(type to rename it), **New** (an empty idea with the current sound), **Duplicate**, **Delete**
(asks: tap again within three seconds), and the list of ideas (tap one to open it). They are kept
in the browser on this phone. The single pattern kept by earlier versions becomes "Idea 1".

### Sending to FreeDAWm

**⋯ › Send to FreeDAWm** makes a FreeDAWm session of the current idea, named after the preset
and the date (`Glass Pad 2026-11-29.fdawm`). An idea without recordings is a plain `.fdawm`
session file, saved to the downloads (Android's share sheet did not take that type); a short
note names the file. An idea with a recorded take is the desktop's **session bundle**
(`.fdawmz`): one zip holding the session and `Audio Files/<layer>.wav`; Pocket offers it to the
share sheet as a zip (`application/zip`) and saves it to the downloads when the browser will not
share it. A page can only learn whether the browser says it *could* share a file and whether the
share was completed or cancelled, not which app took it. On the computer, open either with
**File › Open** (a bundle is unpacked into a folder beside it, as the desktop does with its own).
The session is written with the desktop's own session types and writer
(`apps/pocket/src/export.rs`), so it is in the format the desktop writes today:

- the idea's tempo, 4/4, 48 kHz;
- one instrument track per layer (up to eight), named after its preset, in its colour, with its
  volume, mute and solo;
- each track's instrument is the built-in synth exactly as the desktop's own preset menu sets it
  up (every parameter, the preset's name and its modulation patch), with the quick-edit slider
  changes and the macro values on top;
- the layer's notes as one MIDI clip from bar 1, the pattern's length (use the desktop's Loop
  command to repeat it);
- each audio layer as a mono audio track, named after the layer, with its volume, mute and solo,
  and its take as one audio clip from bar 1, the pattern's length, the take's gain as the clip's
  gain, the nudge applied (round the loop, as Pocket plays it). The WAV is 32-bit float at the
  rate the phone recorded (the desktop converts it to the session's rate on opening). The zip is
  written by hand (`apps/pocket/src/bundle.rs`: stored entries, the layout of the desktop's
  `session_bundle`), as the desktop's writer lives in its engine crate, which does not build for
  the browser; the desktop's own reader opening it is tested.

**⋯ › Export MIDI file** makes a standard MIDI file (format 1, 960 ticks a beat, a track per
layer named after its preset, the tempo and 4/4) for any other program.

Android Chrome shares only some file types; when it does not offer to share a `.fdawm` or `.mid`
file, the file goes to the downloads instead.

### Limits of recording in a browser

- **The delay is the browser's to report.** Chrome on Android reports an output delay that is
  often a guess, and usually no input delay at all; Bluetooth adds 150–300 ms that no API
  reports. Calibration measures the real round trip, but only on the speaker; with headphones
  the estimate plus your nudge is all there is.
- **The route is not visible.** A page cannot tell the speaker from wired headphones; Pocket keys
  calibration by the output device id and reported delay, so plugging headphones in may or may
  not be noticed. Calibrate again after changing the output.
- **The phone may still process the microphone.** Pocket asks for echo cancellation, noise
  suppression and automatic gain off; some phones apply their own processing anyway, or give a
  different rate. The pane says when the browser kept some processing on.
- **Background.** When the page goes to the background (screen off, another app) the browser
  stops the sound; Pocket then ends the recording (whole passes so far are kept) and closes the
  microphone.
- **Storage can be cleared.** Unless the browser grants persistent storage, it may clear Pocket's
  recordings when the phone runs short of space; send ideas you want to keep to the desktop.
- **Timing is per block.** Input is read in the browser's 128-sample blocks, stamped with the
  output's sample clock; the alignment is exact in the automated check (a loopback), but a real
  phone's input and output clocks may drift a little over long recordings.

### The preset browser

Tap the preset's name. A sheet opens over the top of the screen (down the left side in
landscape); the keys below it (to its right in landscape) stay playable, so you can audition
while you browse.

- The groups are the desktop's: each preset's own group (Basics, Patched, Bass, Lead, Pad, Keys,
  …, in the order they first appear in the factory list; "Other" for a preset without one), and
  within a group the presets in their own order, with a heading where the tier changes (Simple,
  Expected, Special, Wild), as in the desktop's preset menu. **All** lists everything, with the
  group in the headings; **★ Favourites** lists the starred ones.
- Each row has the preset's name and its description; tap a row to load it (the browser stays
  open; the loaded preset is highlighted). The star marks a favourite; favourites are kept in this
  browser on this phone (by name, per synth).
- The search box narrows the list to presets whose name, group, tier or description contain
  every word typed (any case).
- The ‹ › arrows step within what the browser last showed: the group, the favourites or the
  search, going round at the ends.
- **Done** closes it.

### Quick edit

**Edit** opens a panel of large sliders over the top of the screen (left side in landscape;
the keys stay where they are and keep their size). Drag anywhere on a slider's track; the value
shows above your finger while you drag and is heard at once; a double tap puts the preset's
value back. Loading another preset puts every slider back to that preset.

The sliders:

- the preset's **macros**: the ones the preset uses, with the preset's names for them (for
  example Tone and Thump), working as the desktop's macro knobs (each moves what the preset
  assigned to it). About half the factory presets use none, so the panel then starts with the
  synth's own controls;
- **Burley**: Cutoff, Resonance, Filter Env (how far its envelope opens the filter), Attack,
  Release, Level;
- **Cicada**: Position (where in the wavetable it plays: its signature), Warp Amount, Cutoff,
  Resonance, Attack, Release, Level;
- **Steeple** (FM: no filter, and every operator has its own envelope): Brightness (the levels of
  the operators that modulate others in the preset's algorithm, 0–200 % of the preset's), Attack
  and Release (the envelope times of the operators you hear, ⅛× to 8× the preset's), Level.

The slider changes are kept with the layer (in the idea), come back after a reload, and go with it
to the desktop. The plumbing keeps every parameter's value, so more controls (up to a full editor)
can come without redoing it.

## Building

One command, from the repository root (needs the Rust target once:
`rustup target add wasm32-unknown-unknown`):

```
cargo xtask pocket
```

It builds the WebAssembly module (`apps/pocket`, `pocket` profile) and writes a static site to
`dist/pocket/`:

```
dist/pocket/vercel.json          the host's settings (cache rules), Vercel reads it
dist/pocket/public/index.html    the page
dist/pocket/public/pocket-<hash>.js, worklet-<hash>.js, pocket-<hash>.wasm
```

`--out DIR` writes somewhere else; `--wasm-opt` also shrinks the module with binaryen's
`wasm-opt -Oz` if it is installed (optional, untried here). The files have their content's hash in
their names, so they can be cached for a year and a new build is always fetched fresh.

To try it on a computer, serve `dist/pocket/public` with any static web server and open it in
Chrome (for example `python3 -m http.server -d dist/pocket/public 8000`, then
http://localhost:8000). A phone needs **https** (or localhost) for the audio thread, which is what
the Vercel preview gives.

There is no JavaScript framework or package: the page (`apps/pocket/web/`) is plain HTML, CSS and
JavaScript, and the module has no glue library either (plain number exports, `src/ffi.rs`). No
cross-origin isolation headers are needed (nothing uses shared memory).

### Tests

- `cargo test -p soundcraft-pocket`: the pattern model (adding, moving, lengths, deleting,
  velocity, undo/redo, recording with and without quantize, the stored form), the roll's
  touch-to-tick/pitch/note mapping, zoom, scroll, fit and following, tap tempo; the player (notes
  on their exact samples whatever the block size, the loop's wrap, note-offs at the loop's end,
  a tempo change mid-play, the click and count-in, note-offs before note-ons, nothing stuck on
  Stop or a synth switch, recording with the delay taken off); the browser's groups, search, favourites filter and stepping;
  each synth's quick-edit controls, the presets' macros, sliders, reset, Steeple's scaled
  controls, an edit written as a desktop preset and read back, an edit heard through the synth;
  both keyboard layouts and their touch-to-note mapping (the
  honeycomb's interlocking, no dead gaps, banks, stretch), the octave limits, two fingers on one key, the limiter, preset stepping, and each synth playing a note and
  an 8-note chord under full scale.
- `cargo test -p soundcraft-pocket-check` (`apps/pocket-check`, desktop only: it builds the
  desktop engine): writes a Pocket export, opens it with the desktop's own **File › Open**
  (`session.open`), checks the tempo, meter, tracks, colours, volumes, mutes, instruments (every
  parameter, preset name, patch, slider changes, macros) and notes, renders a bar with the
  desktop's mixer and hears it, and checks that for every factory preset of the three synths the
  instrument Pocket writes is the one the desktop's own preset menu makes. It is not part of the
  Pocket workflow (that one does not build the desktop), but `cargo xtask ci` runs it.
- `apps/pocket-check` also opens a **bundle with a recording** through the desktop's File › Open:
  the audio track and its clip are in place, the 44.1 kHz take is converted to the session's rate,
  in the desktop's mixdown the recorded click starts within 1 ms of beat 2 together with a MIDI
  note there, and a 20 ms nudge moves it 20 ms there too.
- `node apps/pocket/tests/browser.mjs [dist/pocket/public] [--shots DIR]` (after
  `cargo xtask pocket`; needs Node 22 and Chrome or Chromium, no packages): opens the site in
  headless Chrome emulating a phone with touch, taps start, plays a three-finger chord and a slide
  on each synth on the honeycomb in portrait and landscape (and once on the piano keys), presses
  one note on two banks, touches a gap, steps presets and octaves, checks middle C is named C3,
  browses (groups, a row loaded and auditioned with the browser open, arrows within a group,
  a favourite, a search), keeps each synth's last preset, drags, double-taps and hears the
  quick-edit sliders; on the piano roll adds, moves, lengthens, deletes (double tap and Del), undoes
  and redoes notes, sets a velocity, scrolls without adding, pinch-zooms, plays a pattern and
  checks it is silent before its first note and sounding after it, loads a preset while it plays,
  records a note from the keys after the count-in, and keeps the pattern through a reload; keeps
  ideas (new, rename, duplicate, delete) and hands over a FreeDAWm session and a MIDI file; adds,
  selects, mutes, solos, turns down, duplicates and deletes layers, gives one its own synth,
  records into the selected layer, checks stepping Cicada's presets and selecting layers cause no
  dropouts, plays the layers together, exports a track per layer, and measures the load of 4 and
  8 layers of each synth; adds an audio layer and checks its pane fits at 360, 390 and 412 px,
  opens Chrome's fake microphone (its level reaches the meter), checks calibration says when it
  cannot hear the clicks, then, through a loopback (the output fed back as the input 80 and
  150 ms later), that calibration measures the round trip, that a recording keeps whole passes
  (the last plays, earlier ones are alternates), that what was recorded lines up with the notes
  it heard whatever the round trip, that stopping in the count-in keeps the take, that muting
  the others while recording keeps them out, and that an alternate can be picked; makes the
  browser refuse the microphone, find none, find it busy, pretend the page is insecure and fail
  a save for lack of space (each says so and keeps the take); reloads (the takes come back from
  storage), sends a bundle (its session, audio track and WAV are checked), plays four audio
  layers with two synth layers (load), and deletes layers (their audio is freed); checks
  the landscape layout at 800×330, 844×390 and 915×412, the manifest
  and its icons, and full screen,
  and checks that sound reached the output, the keys let go, and nothing was logged as an error.

## Putting it on a phone (GitHub Actions and Vercel)

The workflow **Actions › Pocket › Run workflow** (`.github/workflows/pocket.yml`) builds the site,
runs both tests, and uploads the site as the artifact `pocket-site`. If the repository has the
three secrets below, it also deploys it to Vercel as a **preview** and writes the link in the run's
summary. Without them it skips that step and still succeeds. It only runs when started by hand.

One-time set-up on Vercel and GitHub:

1. On vercel.com, create a project (Add New › Project). Do not connect it to the GitHub
   repository (GitHub Actions does the building); if the wizard insists on a repository, choose
   "Other" as the framework and leave the build settings empty. The site's `vercel.json` sets
   the framework to "Other" and the output folder to `public`.
2. Make a token: Account Settings › Tokens › Create (scope: the team that owns the project).
3. Find the IDs: the project's Settings › General shows the **Project ID**; the team's Settings ›
   General shows the **Team ID** (for a personal account, the account's ID under Account
   Settings). Alternatively run `vercel link` in any folder and read `.vercel/project.json`
   (`orgId`, `projectId`).
4. On GitHub: the repository's Settings › Secrets and variables › Actions › New repository secret,
   three times: `VERCEL_TOKEN`, `VERCEL_ORG_ID` (the team or account ID), `VERCEL_PROJECT_ID`.
5. Run the workflow (Actions › Pocket › Run workflow, pick the branch). The preview link is in the
   run's summary.
6. Vercel protects preview links by default (Deployment Protection, "Vercel Authentication"): the
   phone then has to be signed in to Vercel to open it. Either sign in on the phone, or turn the
   protection off for previews in the project's Settings › Deployment Protection.

The deploy commands (`vercel pull --yes --environment=preview`, `vercel build`,
`vercel deploy --prebuilt`) follow Vercel's guide for GitHub Actions; they have not been run from
here (no Vercel account was used), so the first run is the real test of that step.

## Reading the readout

| Field | What it means | Good / bad |
|---|---|---|
| **Delay** | (Shows "high delay: Bluetooth?" in yellow when the output part is over 100 ms.) What the browser reports between the audio thread and the speaker: `base` (the browser's own buffering) + `out` (the phone's output path), in milliseconds. "measured" is Chrome's own running average of the delay of the sound actually played, where it reports it. The real touch-to-sound delay is this **plus** the touch screen's own delay (often 10–30 ms on Android) and about one block. | Under ~20 ms feels like an instrument; 20–40 ms is playable for sketching; over ~50 ms feels late. |
| **Load avg / peak** | How much of each audio block's time the synth takes to render, in the audio thread: the average of the last second and the worst 0.1 s since the last synth or preset switch (each sound is measured on its own) or **Reset counts**; "all-time" is the worst since Reset counts, shown when it is higher. The audio thread only has a millisecond clock, so light loads can read low (even 0 %); heavier loads read truer. **8-note test** is the same synth and preset rendering an 8-note chord on the page's thread, timed with a fine clock, right after each switch: a steady estimate of what a full chord costs. **late blocks**: blocks that certainly took longer than their time. | Under 50 % is comfortable; over ~70 % (or any late blocks) the phone is close to its limit and dropouts will follow. Turns yellow at 40/60 %, red at 70/90 %. |
| **Dropouts** | Chrome's count of moments the sound card got nothing in time (underruns) since the first note (start-up hiccups are not counted) or since Reset counts, as the line says, and how many ms of silence it filled in. If the browser does not report them, the late blocks are shown instead with a "?". | Should stay 0 while playing. Switching **to Cicada**, or between Cicada presets, does cause some (see Known limits). |
| **Rate / buffer** | The sample rate (Android phones: usually 48 kHz) and the block size the synth renders in (128 frames, about 2.7 ms at 48 kHz); `device ≈` is the browser's buffer worked out from `base` (in frames). | — |
| **Out / limiter** | The loudest output in the last quarter second (dBFS), and how far the limiter turned it down (now, and the most since Reset counts). | The limiter working now and then on big chords is normal. |
| **Audio** | `running`, or `suspended` / `interrupted` (the phone paused the sound; tap to resume), or `stalled` (the audio thread stopped answering). Also whether the screen is kept on and how long the last preset switch took in the audio thread. | — |

The folded line shows the delay, load (avg/peak), dropouts, and "Bluetooth?" or the audio state
when they need attention.

For a go/no-go: play the heaviest presets you care about (Cicada and Steeple, chords of 6–8
notes) for a minute, then read Load peak, late blocks and Dropouts; and judge the delay by playing
quick repeated notes.

## Known limits

- **Background stops the sound.** When the page goes to the background, the screen locks or
  another app takes the audio, Chrome pauses it; every held note is released. Coming back usually
  resumes; if not, "Tap to resume" appears.
- **Bluetooth headphones and speakers add their own delay** (often 100–250 ms), whatever the app
  does, and Chrome's reported delay may not include all of it. Use the phone's speaker, wired or
  USB headphones for the test.
- The reported delay comes from the browser and phone; some phones report 0 or a rough figure for
  `out`. Trust your ears and the "measured" figure where shown.
- Switching a layer's synth or preset fades the sound out (about 10 ms) first. A preset on the
  same synth reuses that synth; a different synth is made in the audio thread: Burley and Steeple
  in well under a millisecond, **Cicada builds its wavetables** (about 120 ms on a desktop
  processor, longer on a phone), so turning a layer into Cicada (adding a Cicada layer, opening
  an idea with Cicada layers) still causes a burst of dropouts. Selecting layers and stepping
  through Cicada's presets no longer do.
- In full screen Pocket keeps only a small top margin: Android reports its status-bar strip as a
  safe area even when nothing is drawn there. A phone whose camera hole sits in the top edge
  could cover the top of the header row a little there (untested on a real phone).
- The pattern plays through the same synth as the keys: a pattern note and a held key on the
  same pitch share one voice (the note sounds until both have let go).
- Keys recorded while recording are placed to within one audio block (about 3 ms), plus whatever
  the phone's touch screen adds; the output's reported delay is taken off.
- Velocity from the keys is fixed (100); no sustain pedal; a finger sliding to another key restarts the note
  there (legato on mono presets). Nothing here stands in the way of a piano roll later: the
  keyboard only turns touches into note numbers, and the synth takes notes from anywhere.
- The first visit downloads about 5.5 MB (the module holds all of FreeDAWm's built-in DSP; Vercel
  sends it compressed, about 2.5 MB). After that the browser keeps it.
- Tested here only in headless desktop Chrome with phone emulation (no real phone, no real sound
  card): the numbers on a phone are the point of the test.
