# Importing a Pro Tools session

FreeDAWm reads Pro Tools session files (`.ptx`, Pro Tools 10 and later) two ways, both in
**File › Import** (and found by typing "pro tools" in Search):

- **Pro Tools Session...** (`file.import_ptx`, the usual one) opens the Pro Tools session as a
  **new, unsaved session** of its own, the way File › Import › DAWproject... does. If the open
  session has unsaved changes you are asked to save them first. The new session is named after
  the file and gets the Pro Tools session's sample rate, bit depth, tempo map, meters, key
  signatures, timecode start and frame rate, so everything sits where it sat. Save it with
  File › Save Session As....
- **Pro Tools Session into Current Session...** (`file.import_ptx_into`) adds the Pro Tools
  session's tracks, clips and markers to the session you have open, below your tracks. Everything
  it adds is one undo step: one Undo takes it all away again. See
  [Importing into the open session](#importing-into-the-open-session).

Either way a report of what came across goes in the **Notes** tab (tagged `ptx`), with a
one-line summary in the status line.

It reads the session file and the audio it uses. It never changes or writes the `.ptx`, and there
is no `.ptx` export.

## Before you import

- Keep the session folder as Pro Tools left it: the `.ptx` with its **Audio Files** folder beside
  it. Audio is looked for in `Audio Files` and next to the `.ptx`.
- To get the session as it was (tempo map, meters, key signatures, timecode start and frame
  rate), use **Pro Tools Session...**, which opens it as a new session.
- Audio is referred to where it is, as File › Import › Audio does, unless
  FreeDAWm is set to copy imported audio. Audio that is not found comes in **offline** under its name: its
  clips are there, silent; relink it with Clip › Relink Audio....

## Importing into the open session

**Pro Tools Session into Current Session...** is for bringing a Pro Tools session's tracks into
a song you are already working on. What it does:

- **Your tracks are left alone.** The Pro Tools tracks are added below them, in Pro Tools'
  order; nothing of yours is moved, renamed or changed.
- **Track names that clash: both are kept.** A Pro Tools track named like one of yours gets a
  number after its name (`Lead Vox` comes in as `Lead Vox 1`, or the next free number), as a new track with a used name
  always does.
- **Tempo, meters, key signatures and timecode stay yours.** The Pro Tools session's tempo map,
  meters and keys are not brought in (the report says so). It is placed by its timecode start
  against your session's (a Pro Tools session starting at 01:00:00:00 lands where your session's
  01:00:00:00 is); audio clips keep their time in seconds, and bar-based MIDI keeps its time in
  seconds, not its bars, so it may not line up with your bars if the tempos differ.
- **Sample rate stays yours.** A Pro Tools session at another rate has its positions and lengths
  converted to your session's rate, and its audio is converted as File › Import › Audio converts
  a file at another rate. The report notes the conversion.
- **Markers and selections are added** to yours, numbered after your last one; your markers stay
  as they are.
- **The master fader stays yours.** The Pro Tools master (its fader, plug-ins and automation) is
  not brought in, and none is added to a session that has no master; the report lists it.
- **Groups** are added with the next free group letters. **Buses** are matched by name: a Pro
  Tools output or send to a bus whose name your session already uses goes to that bus.
- **With an empty session** (a new or closed session with no tracks yet, nothing but a master)
  the item is greyed out and its tooltip says to use Pro Tools Session... instead, which gives
  the Pro Tools session its own tempo map and timecode. FreeDAWm always has a session open (after
  File › Close Session it is an empty untitled one), so this is also the "no session open" case.
- Everything it adds (tracks, clips, markers, groups, buses, the report note) is **one undo
  step**.

## What comes across exactly

- **Tracks** in Pro Tools' order: audio (mono and stereo), MIDI, instrument, aux, routing folders,
  the master fader (in a new session; importing into the open session keeps its own master), with
  names, comments, hidden and inactive states, mute, solo and folder nesting.
- **Mixer:** fader level, pan (both pans of a stereo track), outputs and inputs (the master's
  output is the main output; other names become buses of that name), sends with level, pan,
  mute and pre/post fader, groups (edit, mix or both, on or off).
- **Automation:** volume, pan, mute and send level/pan/mute lanes.
- **Audio clips:** position, where in the file they start, length, sync point, fade in and fade
  out (equal power, or linear for Pro Tools' equal-gain fades), clip gain and its envelope, clip
  mute, alternate playlists (as extra playlists of the track).
- **Split-mono files** (`name.L` and `name.R`) on a stereo track become one stereo file in the
  session; a stereo file plays as it is.
- **MIDI clips:** notes with velocity, controllers, pitch bend, channel and poly pressure,
  program and bank changes, SysEx.
- **The timeline:** tempo changes, meters, key signatures, markers and selections (memory
  locations) with their comments, the timecode start and frame rate (tempo, meters, keys and
  timecode only in a new session).

## What comes across approximately (the report says each one)

- **Track colour:** Pro Tools' colour values are not in the file and not published, so a Pro
  Tools colour number picks a colour of FreeDAWm's palette (always the same one for the same
  number). It is not a nearest-colour match.
- **Stock plug-ins with a clear FreeDAWm match** come in as FreeDAWm's own, with their settings:
  - EQ3 7-Band → CleanQ (HPF, low shelf, three bells, high shelf, LPF as bands 1–7; input and
    output gain summed into CleanQ's output). The low and high bands are taken as shelves.
  - EQ3 1-Band → one CleanQ band of the same type.
  - Dyn3 Compressor/Limiter → Compressor/Limiter (threshold, ratio, attack, release, knee,
    make-up gain, side-chain filter). The settings are copied; the two do not compress
    identically.
  - Trim → Trim (gain within 0.06 dB of Pro Tools', phase invert).
- **Loops:** a looped clip becomes looped copies (as Clip › Loop makes). When Pro Tools' loop
  length is not the clip's length, the copies are spaced by the loop length.
- **Clip groups** come in as their clips, grouped; the group's name is not kept.
- **Crossfades:** where both clips have audio past the cut, they overlap for the crossfade as in
  Pro Tools; otherwise the crossfade becomes a fade out and a fade in at the cut.
- **Basic folders** come in as folder tracks; **VCAs** without the tracks they control.
- **Timing:** notes and tempo changes between FreeDAWm's 960-a-beat ticks move to the nearest
  tick; a meter change that is not on a bar line starts at the bar it falls in; imported into a
  session at another sample rate, its positions are converted; drop-frame rates FreeDAWm lacks (30, 60, 119.88
  and 120 drop) are counted at the non-drop rate.
- Pan positions are copied; FreeDAWm's pan law applies (−3 dB centre by default).

## What is left out (listed in the report)

- Every other plug-in (reverbs, delays, Channel Strip, amp simulators, dither, third-party
  plug-ins), each named with its track and slot; instrument plug-ins, so an instrument track
  comes in without its instrument; all plug-in automation.
- Elastic Audio, track delay, MPE settings and per-note MPE expression, the LFE level, alternate
  MIDI playlists, which controls a group links.
- MXF and SD2 audio files (they come in offline).
- `.ptf` sessions (Pro Tools 7–9) and anything older are not read.

## Choosing the file

The file dialog of both items lists `.ptx` files. `.ptf` (Pro Tools 7–9) and older sessions are
not read, so they are not listed.

## Reading the report

The note in the Notes tab (tagged `ptx`) starts with the summary, for example:

> Pro Tools Song.ptx: 30 tracks, 30 clips, 4 markers; 2 files offline; 12 things approximated; 9 things not carried (see Notes)

then a line about the session (Pro Tools version, sample rate, bit depth, start timecode), then
one line per item, each starting with **Exact:**, **Approximated:**, **Offline:** (an audio file
not found or not readable, and why) or **Not carried:**.

## Safety

The file is read by `crates/ptx`, the session reader of ptx-session-kit (MIT), vendored and
hardened: a damaged or deliberately broken file gives an error or a partial import, never a crash
or a hang (see `crates/ptx/README.md`).

## Limits of the testing so far

The import has been tested on the two clean-room sessions that come with ptx-session-kit (made by
its own writer, not saved by Pro Tools) and on damaged copies of them. It has not yet been tried
on a session from a real Pro Tools user. Please report sessions that do not come in well.
