# Last completed step: RichEdit CP1252 and headless WordPad qualification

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
