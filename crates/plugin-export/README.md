FreeDAWm FireStation plug-ins (VST3 and CLAP)
=============================================

Five of FreeDAWm's FireStation effects as plug-ins for any DAW that loads VST3 or CLAP:

  FreeDAWm Comp    compressor (three lanes, five detector styles, sidechain input)
  FreeDAWm Delay   delay, free or synced to the DAW's tempo
  FreeDAWm Dist    distortion
  FreeDAWm Twine   clipper + true-peak limiter for mastering
  FreeDAWm Amp     guitar amps with their cabinet impulse responses built in

Each plug-in is its own file, in two formats: "FreeDAWm Comp.vst3" and "FreeDAWm Comp.clap",
and so on. Install the format your DAW uses (both is fine; the DAW lists each once per format).
"FreeDAWm FireStation.vst3" / ".clap" hold all five in one file instead: install EITHER the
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

- No custom window yet: your DAW shows its own generic controls for every parameter.
- Each plug-in has a Bypass parameter, which DAWs use as their bypass switch.
- Comp has a sidechain input: route a track to it in your DAW to key the compressor from it.
- Delay follows your DAW's tempo when its sync mode is on.
- Projects save every parameter; reopening a project restores the exact sound.
