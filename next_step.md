# Next step: Native RichEdit import and file-dialog qualification

CP1252 import and supported paragraph/character formatting now pass independent
guest edit/save/reopen checks and a real Wine WordPad headless session. Complete
isolated native WordPad/Zenity open/edit/save/reopen qualification when Xvfb and
input automation are available, and obtain Windows-oracle RichEdit evidence.
The current environment has WordPad but lacks Xvfb and xdotool.

Remaining file-dialog work: in-picker filter changes, custom filters and
Windows wildcard/case qualification. Native overwrite confirmation also needs
qualification against WordPad. Keep unsupported RTF destinations/controls and
non-CP1252 code pages explicit; font-specific encodings and extended format
properties should follow exercised application needs. Default formatting now
has separate state, but SCF_WORD and UTF-16 selection-index parity remain
outside the model.
