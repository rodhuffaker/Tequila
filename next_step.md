# Next step: RichEdit fonts/faces and paragraph formatting, or Save As filter index

Character runs (bold/italic/underline/strikeout, size, color) now round-trip
through `EM_SET/GETCHARFORMAT` and RTF. Remaining RichEdit / Save As boundaries:

1. Fonts and paragraph formatting. `char_fmt` has no font face (`\fN`/`fonttbl`)
   and the control has no paragraph model (alignment, indents, `\par`-level
   attributes). Add a font table driven by `CHARFORMAT.szFaceName` and, if an
   application needs it, `PARAFORMAT`/`EM_SETPARAFORMAT`. Also consider
   `CHARFORMAT2` fields (back color, weight, etc.) once a guest exercises them.

2. Save As filter index. The common dialog still ignores
   `lpstrFilter`/`nFilterIndex`: it neither shows the guest's filters in the
   picker nor reports which filter was active on return. Carry the filter list
   to the host picker and write the selected `nFilterIndex` back. Keep
   `lpstrDefExt` as the suffix source until a Windows oracle settles whether the
   selected filter should drive it.

Still unproven without a Windows oracle: every RichEdit RTF detail here is our
own serialization, not compared against a real RichEdit. Interactive overwrite
against real WordPad on a live Zenity picker also remains unproven (GTK filename
completion blocked the earlier probe); qualify decline and accept on an isolated
Xvfb session if one is available.
