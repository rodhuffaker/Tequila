# Next step: per-run RichEdit character formatting, or Save As filter index

Unedited RTF now round-trips verbatim, so a plain open/save preserves
formatting. The remaining Save As / RichEdit boundaries:

1. Per-run character formatting. The RichEdit control has no formatting model:
   once the text is edited, the retained RTF is dropped and output collapses to
   plain `{\rtf1\ansi ...}`. Real formatting preservation across edits needs
   `EM_SETCHARFORMAT`/`EM_GETCHARFORMAT` and `CHARFORMAT(2)` runs (bold, italic,
   size, color) carried in the control state and emitted into RTF. Build a
   fixture that sets a character format on a selection, streams out, and reads
   the markup back. This is the larger piece and should be staged (whole-control
   default format first, then per-selection runs).

2. Save As filter index. The dialog ignores `lpstrFilter`/`nFilterIndex`: it
   neither shows the guest's filters in the picker nor reports which filter was
   active on return. Carry the filter list to the host picker and write the
   selected `nFilterIndex` back. Keep `lpstrDefExt` as the suffix source until a
   Windows oracle confirms whether the selected filter should drive it.

Interactive overwrite against real WordPad on a live Zenity picker is still
unproven (GTK filename completion blocked the earlier probe). If an isolated
Xvfb session is available, qualify both decline and accept on the native picker.
