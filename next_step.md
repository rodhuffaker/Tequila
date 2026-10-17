# Next step: RichEdit import qualification and text encoding

RTF import now models the common character and paragraph formatting subset,
so supported formatting survives edits and serialization. Next qualify this
path with an isolated live WordPad open/edit/save/reopen session and extend
RTF ANSI decoding using exercised code-page declarations (especially CP1252).
Add independent guest coverage for imported paragraph properties and mixed
Unicode/ANSI input; obtain Windows-oracle evidence where available.

Keep unsupported destinations and controls explicit and avoid claiming
arbitrary RTF round-trip fidelity. CHARFORMAT2/PARAFORMAT2 extensions should
follow exercised application needs.

Remaining file-dialog work: in-picker filter changes, custom filters and
Windows wildcard/case qualification. Windows-oracle RichEdit and isolated
live WordPad/Zenity qualification remain outstanding.
