# Next step: safe WordPad Save As overwrite and picker filters

New-file basic-RTF Save As now works with Zenity on an isolated Xvfb display:
WordPad selects a mapped host path without an extension, Tequila appends the
requested `.rtf`, the file persists, and a fresh process visibly reloads it.
A native Save As cancel also exits normally. The ANSI and Unicode dialog paths
have a focused guest regression. See [application probes](tests/applications/README.md)
and the [behavior ledger](docs/BEHAVIOR_LEDGER.md).

The next boundary is overwrite safety. WordPad requests `OFN_OVERWRITEPROMPT`;
Zenity's `--confirm-overwrite` checks the raw name chosen in GTK, but Tequila
may add `.rtf` *after* Zenity returns. A no-suffix selection can therefore map
to an existing `.rtf` that Zenity did not check. Add a focused guest regression
for that collision and for explicit extensions, implement confirmation against
the final mapped path without bypassing host permission, then qualify both
cancel and accept on the native picker. Carry the selected filter/default
extension and `OFN_EXTENSIONDIFFERENT` semantics through the adapter as needed.
Repeat portable tests, the opt-in WordPad probe and an isolated native session;
verify the original bytes are unchanged on cancellation. RichEdit formatting
preservation is separate work, not a consequence of basic-RTF Save As.
