FreeDAWm FireStation plug-ins (VST3 and CLAP)
=============================================

FreeDAWm's effects, meters and instruments as plug-ins for any DAW that loads VST3 or CLAP:

  FreeDAWm Comp         compressor (three lanes, five detector styles, sidechain input)
  FreeDAWm Delay        delay, free or synced to the DAW's tempo
  FreeDAWm Dist         distortion
  FreeDAWm Twine        clipper + true-peak limiter for mastering
  FreeDAWm Amp          guitar amps with their cabinet impulse responses built in
  FreeDAWm Sat          saturation
  FreeDAWm Tape         tape machines: saturation, wow and flutter
  FreeDAWm Filter       envelope, LFO and step filters (synced to the DAW's tempo)
  FreeDAWm Reverb       rooms, halls, plate, spring, cloud and shimmer
  FreeDAWm ChamberMade  a reverb chamber you build yourself
  FreeDAWm Mod          choruses, flangers, phasers, tremolos, vibratos (tempo-synced)
  FreeDAWm Pitch        octaves, harmonies, whammy
  FreeDAWm Transient    attack and sustain shaping
  FreeDAWm Swale        automatic volume swells
  FreeDAWm Sift         de-esser that also catches plosives
  FreeDAWm Manners      automatic balance equaliser
  FreeDAWm Vint         vintage EQ and colour boxes
  FreeDAWm Rez          dynamic resonance suppressor (sidechain input)
  FreeDAWm Lull         gate and downward expander (sidechain input)
  FreeDAWm Sprawl       four-band stereo imager
  FreeDAWm Keel         bass amplifier
  FreeDAWm Heft         bass enhancer, for low notes heard on small speakers
  FreeDAWm Spectrum     spectrum analyser (meter: the sound passes through unchanged)
  FreeDAWm Loudness Meter  loudness meter with loudness range (passes the sound through)
  FreeDAWm Phase Meter  correlation and stereo scope (passes the sound through)
  FreeDAWm Tuner        tuner (passes the sound through, or mutes it while you tune)
  FreeDAWm CleanQ       24-band dynamic EQ with a dynamic ceiling (sidechain input)
  FreeDAWm CopyQ        match equaliser
  FreeDAWm LevelUp      LUFS gain-matching leveler with delivery metering and dither
  FreeDAWm Shale        drum gate, with a MIDI note per hit (sidechain input, MIDI output)
  FreeDAWm Plumb        pitch correction (choose the key and scale on the plug-in)

Instruments (put them on an instrument / MIDI track):

  FreeDAWm Burley       subtractive synthesizer
  FreeDAWm Steeple      four-operator FM synthesizer
  FreeDAWm Cicada       wavetable synthesizer with unison
  FreeDAWm Lift         sampler: one sample across the keyboard (see below: no sample yet)
  FreeDAWm Pantry       multisampler (see below: no samples yet)
  FreeDAWm Juke         16-pad drum machine with synthesized voices and seven extra outputs

Each plug-in is its own file, in two formats: "FreeDAWm Comp.vst3" and "FreeDAWm Comp.clap",
and so on. Install the format your DAW uses (both is fine; the DAW lists each once per format).
"FreeDAWm FireStation.vst3" / ".clap" hold all of them in one file instead: install EITHER the
separate files OR the FireStation file, not both (they use the same plug-in ids, so a DAW would
see each plug-in twice). Projects saved with one find their plug-ins in the other.

Where to copy them
------------------

Windows
  VST3: C:\Program Files\Common Files\VST3\
  CLAP: C:\Program Files\Common Files\CLAP\
  (Copy the whole "….vst3" folder, not just the file inside it.)

macOS
  VST3: ~/Library/Audio/Plug-Ins/VST3/     (or /Library/Audio/Plug-Ins/VST3/ for all users)
  CLAP: ~/Library/Audio/Plug-Ins/CLAP/
  The plug-ins are not notarised. If macOS refuses to load them after downloading, clear the
  download flag once in Terminal:
      xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/VST3/"FreeDAWm Comp.vst3"
  (and likewise for each file you copied).

Linux
  VST3: ~/.vst3/
  CLAP: ~/.clap/

Then rescan plug-ins in your DAW. They appear under the vendor "FreeDAWm".

Good to know
------------

- The FireStation effects (Comp … Vint), Rez, Lull, Sprawl, Keel, Heft, Plumb, Shale, LevelUp,
  CopyQ, Spectrum, Loudness Meter, Phase Meter and Tuner open the same editor window as in
  FreeDAWm. The other plug-ins show your DAW's own generic controls for now.
- LevelUp's reference tracks and CopyQ's profiles load from audio files you pick (keep the files
  where they are: the project remembers their location). CopyQ's Freeze and measuring from a
  selection need FreeDAWm.
- Your user presets are saved in FreeDAWm's preset folder, so they show up in FreeDAWm too.
- Amp's "Load IR…" loads your own impulse response files (WAV or AIFF); the project
  remembers the file's location, so keep the file where it is. On Linux the file dialog needs
  xdg-desktop-portal (standard on GNOME/KDE) or zenity.
- On Linux the editors need a working OpenGL/Vulkan driver (Mesa is fine).
- The FireStation plug-ins (Comp … Vint, CleanQ, CopyQ, LevelUp, Shale) have a Bypass parameter,
  which DAWs use as their bypass switch; for the others use your DAW's own bypass.
- Comp, Rez, Lull, CleanQ and Shale have a sidechain input: route a track to it in your DAW.
  Lull listens to it with Key set to Trigger, Shale with Trigger From set to Sidechain, CleanQ
  per band with that band's Key switch On.
- Shale sends a MIDI note for every hit (turn on its MIDI Out switch): record or route the
  plug-in's MIDI output to an instrument track in your DAW.
- Plumb: pick the Key and Scale on the plug-in ("Follow the song" means C there, as a plug-in
  cannot read the song's key).
- What needs a FreeDAWm session does not work in a plug-in: links between tracks (CopyQ,
  LevelUp's IN/OUT pair, Shale's kit link: each plug-in works on its own).
- Delay, Filter, Reverb (pre-delay), Mod and Swale follow your DAW's tempo when synced.
- Instruments play MIDI notes from your DAW. The CLAP versions also take pitch bend and
  controllers (mod wheel…); the VST3 versions take notes only for now.
- Juke: pads answer the General MIDI drum notes (kick on C1 / 36, snare 38, hats 42 and 46…).
  Its "Out 2" … "Out 8" are extra stereo outputs: set a pad's Output to one, then enable that
  output in your DAW to give the pad its own mixer channel (a pad on an output your DAW has not
  enabled plays through the main output). Juke plays its synthesized drum voices; loading your
  own samples onto pads needs the custom window, which is coming.
- Lift and Pantry play samples you load, and loading needs the custom window, which is coming:
  until then they are silent.
- Meters and analysis displays show in the editors above. CleanQ's window is coming.
- Projects save every parameter; reopening a project restores the exact sound.
