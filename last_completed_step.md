# Last completed step: Custom filters and native WordPad workflow

Implemented `lpstrCustomFilter` for A/W common-file dialogs: the zero index
selects the custom entry, regular filter indices remain one-based, and the
selected pattern is copied back to the bounded custom buffer. A new independent
guest fixture covers custom and standard selections for both A and W calls.
Linux now uses an embedded GTK3 chooser helper so all filters are selectable
in one picker, with case-insensitive Windows-style `*`/`?` matching, active
filter index return, and GTK's save overwrite confirmation. If GTK3 Python
bindings are unavailable, the existing Zenity fallback maps `*.*` to `*`,
expands ASCII case variants, and broadens unusually long patterns with `?`.
That fallback may show extra names; neither backend establishes Windows
wildcard parity.

Requalified WordPad selected Open, edit, existing-file Save, and fresh-process
reopen through real Zenity in a private Xephyr display. Both WordPad processes
closed with exit code 0; the reopened frame showed the saved text. The bounded
trace had no unresolved imports, failed window creations, or guest exceptions.
This is Linux/Wine qualification, not a Windows-oracle observation.

The GTK chooser was opened from native WordPad in Xephyr; the single picker and
filter selector were visible. Filter switching and overwrite confirmation have
not been exercised end to end. Focused checks passed before the GTK helper
integration: custom filter guest (1), file-dialog guest regressions (3),
save-dialog extension/overwrite regressions (3), GTK fallback pattern mapping
(2), and `git diff --check`. Windows-oracle evidence and non-ASCII case parity
remain outstanding.

## Previous completed step: RichEdit and file-dialog requalification

Re-ran the scripted Wine WordPad open/edit/save/fresh-process-reopen probe
successfully (1 passed). Re-ran the file-dialog filter/index guest probe
(1 passed), selected-path checks (2 passed), and Save/Save As default-extension,
overwrite-confirmation and explicit-extension checks (3 passed). Zenity is
installed, but this session has no Xvfb, xdotool, or active graphical display,
so native picker interaction cannot be repeated here. There is no Windows
oracle available in this environment; these results are Tequila/Wine
qualification, not Windows observations.

The remaining next-step work is interactive native WordPad/Zenity
open/edit/save/reopen and Windows-oracle RichEdit evidence. File-filter
changes within the picker, custom filters, Windows wildcard/case behavior and
native overwrite confirmation remain explicitly unqualified.

## Previous completed step: RichEdit CP1252 and headless WordPad qualification

RTF import decodes raw/hex CP1252 bytes, honors scoped ANSI code-page
declarations and skips Unicode fallback bytes. Explicit Latin-1 is supported;
other code pages retain the legacy byte mapping and remain unqualified.

The independent round-trip guest now checks imported paragraph properties,
mixed CP1252/Unicode text, supported formatting after edit/save/reopen, and
separation of default character formatting from existing runs. WordPad's
post-save default-font update exposed an incorrect all-text mutation; default
formats now have their own state and preserve the saved document's dirty flag
and retained RTF. Unchanged supported format requests preserve state too.

The installed Wine WordPad executable passed the opt-in headless scripted
cancel/open/edit/save/fresh-process-reopen/normal-close session with bold,
centered indented text, tabs, smart quotes, Greek alpha and euro. Native
Zenity/Xvfb and Windows-oracle qualification remain outstanding. Xvfb and
xdotool are unavailable in this environment.

Recovery validation (2026-10-17): the full workspace suite passed again
(480 tests passed, one opt-in test ignored). The opt-in WordPad probe also
passed separately using the workspace build. Formatting and diff checks passed.
Logs: `/tmp/tequila-recovery-tests.log` and
`/tmp/tequila-recovery-wordpad.log`. Xvfb and xdotool remain unavailable.
