# Next step: RichEdit formatting import

Paragraph alignment, indents and plain tab stops now join character formatting
in the RichEdit model and RTF serializer. Both PARAFORMAT layouts expose the
common supported subset through EM_SET/GETPARAFORMAT.

The largest formatting gap is RTF import: stream-in retains source bytes but
only extracts plain text. Add a scoped RTF parser that populates character
and paragraph models, respecting group state, font/color tables and Unicode
fallbacks. Prove formatting survives a text edit followed by serialization.
Keep unsupported destinations and controls explicit; avoid claiming arbitrary
RTF round-trip fidelity. Add CHARFORMAT2/PARAFORMAT2 extensions when exercised.

Remaining file-dialog work: in-picker filter changes, custom filters and
Windows wildcard/case qualification. Windows-oracle RichEdit and isolated
live WordPad/Zenity qualification remain outstanding.
