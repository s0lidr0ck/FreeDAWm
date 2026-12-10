# File-format parity

> **Last reviewed:** 2026-10-13 · **Last updated:** 2026-11-06 · **Change:** minor (MP3 and Ogg Opus export, Opus import; AAC/M4A export not planned; previously trivial: renamed to FreeDAWm, sessions saved as .fdawm; previously trivial: WAV: empty data chunk with trailing metadata (#466); previously minor: continuous fade curvature in FreeDAWm sessions) · **Compared with:** Avid Pro Tools Ultimate 2026.4.1

> Pro Tools, AudioSuite and Avid are trademarks of Avid Technology, Inc. They are named here only to
> compare features (a workflow many users already know); FreeDAWm is not affiliated with or endorsed
> by Avid. See [NOTICE](../NOTICE).

Every format Pro Tools reads or writes, and ours. The Pro Tools list comes from the document types
its bundle declares (`CFBundleDocumentTypes` in Info.plist: names only, nothing else read) and its
documented import/bounce options. Ours comes from `crates/audio-io` (`detect_format`, `decode`,
`ENCODE_EXTENSIONS`), `crates/engine/src/cmd/file.rs`, `crates/engine/src/score.rs`,
`crates/engine/src/clip_group_file.rs` and `crates/video`.

**File formats: ~40 % ready** (estimated: weighted by how often a Pro Tools user hits each row;
session interchange carries a third of the weight and is at 0 %). Remaining ≈ 70–120 h.

Legend: ✅ supported and tested · 🟡 partial · ❌ missing · — not applicable.

## Sessions and interchange

| Format | Pro Tools | Read | Write | Tests / notes |
|---|---|---|---|---|
| Pro Tools session `.ptx` (and `.ptf` from 7–9) | native | 🟡 | ❌ | G-03. Import only, `.ptx` from Pro Tools 10 on (File › Import › Pro Tools Session..., `file.import_ptx`, as a new session; or into the open session, `file.import_ptx_into`; reader `crates/ptx`, vendored from ptx-session-kit (MIT, owner approved 2026-11-28) and hardened): tracks, routing, sends, groups, folders, clips with fades, crossfades, clip gain, loops and alternate playlists, MIDI, tempo/meter/keys, markers, volume/pan/mute automation, EQ3/Dyn3/Trim as our own; a report of what came across exactly, approximately or not ([pro-tools-import.md](pro-tools-import.md)). Tested on the kit's two clean-room sessions only, never on a session saved by Pro Tools. Missing: `.ptf` and older, writing `.ptx`, other plug-ins, plug-in automation, Elastic Audio, VCA links |
| Session templates `.ptxt` | read/write | ❌ | ❌ | We have no templates at all (G-16) |
| AAF (Advanced Authoring Format) | import/export | 🟡 | ❌ | #40, G-03. Import of the audio (`file.import_aaf`, `crates/aaf`): tracks, clips, fades, crossfades, clip gain, track volume/pan/mute/solo, markers, timecode, embedded and external media (offline when missing), multichannel; tested on synthetic files and, with `FREEDAWM_AAF_SAMPLES`, 65 real Pro Tools, Media Composer, Premiere and Resolve files (62 match their known answer). Not read: speed changes, clip pan, MXF media, effects, video. No export |
| OMF | import/export | ❌ | ❌ | Legacy, still delivered by some editors |
| Media Composer–compatible session | export | ❌ | ❌ | AAF variant |
| ADM BWF (Dolby Atmos master) | import/export | ❌ | ❌ | G-12 |
| FreeDAWm session `.fdawm` + `Audio Files/` | — | ✅ | ✅ | JSON (serde); mutated-file property test loads or fails cleanly; plugin state embedded. Fades save optional `curvature` (-1..1); missing values default to 0 and preserve legacy envelopes |
| Import Session Data (from another session) | Pro Tools sessions | 🟡 | — | From `.fdawm`; a `.ptx` comes in whole as new tracks below the open session's with File › Import › Pro Tools Session into Current Session... (one undo step; the session keeps its tempo, timecode and master; no choosing of tracks or parts yet), or opens as a new session with Pro Tools Session... |
| Session info as text | export | — | ✅ | `file.export_session_text` |
| Clip groups `.rgrp` / ours `.scgrp` | read/write | 🟡 | 🟡 | Our own `.scgrp` format; Pro Tools' clip-group files not read |
| Track presets, fade presets, I/O settings, workspace, sync settings | read/write | ❌ | ❌ | Their equivalents don't exist yet (G-16) |

## Audio

| Format | Pro Tools | Read | Write | Tests / notes |
|---|---|---|---|---|
| WAV / BWF (PCM 16/24/32, float 32), `bext` | native | ✅ | ✅ | Native reader/writer, TPDF dither option; also 8-bit and float 64 read. An empty data chunk followed by metadata reads as no audio; an unfinalised recording's audio is still read (#466). |
| RF64 / BW64 (> 4 GiB) | read/write | ✅ | ✅ | `encode_wav_rf64` |
| WAV `WAVE_FORMAT_EXTENSIBLE` multichannel with channel mask | read/write | ✅ | ✅ | `encode_with_channel_mask`; default 5.1 import creates a stereo track (#89, PR #128) |
| AIFF / AIFF-C | native | ✅ | ✅ (`fl32`) | Native |
| FLAC | import | ✅ | ✅ | Own encoder |
| MP3 | import, bounce | ✅ (symphonia) | ✅ | Bounce Mix and Bounce Stems, CBR 32–320 kbps (default 320), via the pure-Rust `rusty_mp3`; mono or stereo; sessions above 48 kHz are converted to 44.1 or 48 kHz; LAME/Xing Info frame for gapless playback. At 256 kbps and below the encoder keeps the encoded frames in memory until the end (its bit-reservoir pass), so memory grows with the file's size |
| AAC / M4A / MP4 audio | import, bounce | ✅ (symphonia) | ❌ | Export not planned (owner decision, 2026-11-06): the pure-Rust encoders measured too slow and below ffmpeg's quality, and the platform encoders would leave Linux and the web build out |
| ALAC | import | ✅ | ❌ | |
| Ogg Vorbis | — | ✅ | ❌ | Beyond Pro Tools |
| Ogg Opus | — | ✅ | ✅ | Beyond Pro Tools. Bounce at 6–510 kbps (default 160) via the pure-Rust `rusty-opus`, mono or stereo, coded at 48 kHz (other rates converted); import through the same crate (symphonia has no Opus decoder), channel mapping family 0 only |
| CAF | — | ✅ | ❌ | |
| Sound Designer / SD II | import (legacy) | ❌ | — | Rare today |
| ReCycle / REX | import | ❌ | — | Loops |
| MXF audio (OP-Atom, OP1a) | import | ❌ | ❌ | Avid media; FilmCraft has an MXF reader to learn from |
| iXML / polyphonic field-recorder metadata | read | ❌ | ❌ | G-17 |
| Peak overviews | `.wfm` cache | ✅ (own, in memory) | — | `audio-io::peaks`; not cached on disk |

## MIDI and notation

| Format | Pro Tools | Read | Write | Tests / notes |
|---|---|---|---|---|
| Standard MIDI File (type 0/1) | import/export | ✅ | 🟡 | Exported MIDI omits imported controllers and ignores the tracks filter (#87, #98; PR #125) |
| MusicXML (to Sibelius) | export | — | ✅ | `file.export_sibelius`, `score.rs` |
| Printable score | print | — | ✅ (SVG) | |

## Video

| Format | Pro Tools | Read | Write | Tests / notes |
|---|---|---|---|---|
| QuickTime / MP4, H.264 | import, bounce | ✅ | ❌ | Own pure-Rust decoder (Baseline/Main/High); mutated-movie fuzzing |
| ProRes (all flavours) | import | ✅ | ❌ | Own decoder |
| Motion JPEG | import | ✅ | ❌ | |
| HEVC, AV1 | import | ❌ | ❌ | G-17 |
| DNxHD / DNxHR, MXF video | import | ❌ | ❌ | G-17 |
| Bounce with video | export | — | ❌ | G-17 |

## Plugin and preset files

| Format | Pro Tools | Ours |
|---|---|---|
| AAX plug-ins | the only format it hosts | ❌ (cannot: Avid SDK licence, PACE signing) |
| VST3 / Audio Units / CLAP | — (AAX only) | ✅ hosted (ahead of Pro Tools) |
| Plug-in settings `.tfx` | read/write | ❌ (our own JSON presets per plugin) |

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-11-06 | minor | MP3 and Ogg Opus export (Bounce Mix, Bounce Stems), Opus import; AAC/M4A export marked not planned. Readiness estimate unchanged |
| 2026-10-26 | trivial | The product is renamed FreeDAWm (was SoundCraft); sessions are saved as `.fdawm` and `.scraft` still opens. Estimates unchanged |
| 2026-10-13 | trivial | WAV: empty data chunk with trailing metadata (#466) |
| 2026-10-13 | minor | Fade curvature round-trips in sessions with a zero default for older files. Format version and readiness estimate unchanged |
| 2026-10-10 | major | Created: format inventory against Pro Tools 2026.4.1's declared document types and import/bounce options |
