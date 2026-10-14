# Next step: Save As filter index and formatting preservation

Overwrite safety and `OFN_EXTENSIONDIFFERENT` are implemented and portably
tested. The remaining Save As boundaries are the filter index / filter-driven
default extension and RichEdit formatting preservation.

1. Carry the selected filter index through the picker so the chosen filter's
   extension (not only `lpstrDefExt`) drives the appended suffix, and report the
   index WordPad actually set. Add a focused guest fixture asserting the
   returned `nFilterIndex` and the suffix chosen from a multi-entry filter.
2. RichEdit formatting preservation on save/reload is separate work: a basic-RTF
   round trip does not prove bold/size/color survive. Build a fixture that sets
   character formatting, streams out via `EM_STREAMOUT`, and reads it back.

Interactive overwrite against real WordPad on a live Zenity picker is still
unproven (GTK filename completion blocked the earlier exploratory probe). If an
isolated Xvfb session is available, qualify both decline (original bytes
unchanged) and accept (new bytes written) on the native picker.
