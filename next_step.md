# Next step: RootsMagic d3d11.dll probe and startup-latency triage

Continue the RootsMagic campaign by qualifying the `LoadLibraryW(L"d3d11.dll")`
failure observed right after `Direct3DCreate9` succeeds during startup.
Tequila implements no `d3d11.dll` at all, so the load returns NULL. A single
call site in the exe then runs a very large (~140,000-call) burst of
`CharLowerBuffW`/`LCMapStringW`/`MultiByteToWideChar` before the main window
becomes responsive, adding roughly 30-45 real seconds to startup. It is not
an infinite loop — it does complete, and the app reaches a normal idle
message loop with `SetTimer`/`WaitMessage`/`PeekMessageW` and painting
(`DISPLAY.PRESENT`, `PAINT.BEGIN`/`END`) afterward — but determine whether
this is legitimate one-time guest work (e.g. a GPU-name blacklist scan or
font/locale table build after falling back from a preferred D3D11 path) or a
Tequila-side inefficiency worth fixing for usability. Capture a headless
frame to confirm the window actually renders visible content, not a blank
surface.

Reproduce with:

```
cargo build -p tequila-cli
mkdir -p /tmp/tequila-rootsmagic && cp -r "/home/rodney/.wine/drive_c/Program Files (x86)/RootsMagic 12" /tmp/tequila-rootsmagic/app
target/debug/tequila run --trace --trace-file /tmp/tequila-rootsmagic/trace.jsonl --timeout-ms 50000 --display headless /tmp/tequila-rootsmagic/app/RootsMagic.exe
```

(Use the x64 `Program Files (x86)/RootsMagic 12` copy, not `RootsMagic 11`,
which is 32-bit PE32 and out of scope per the Constitution.)

No qualification has been done yet for opening an actual `.rmtree` database,
entering data, or any Delphi FireMonkey grid/report interaction — this probe
only establishes clean, unresolved-import-free, exception-free startup to an
idle loop. The next-step work beyond latency triage is opening a sample
tree and exercising the main person-editor grid.

Linux has an embedded GTK3 picker with all filters visible in one dialog,
case-insensitive `*`/`?` matching, active filter index return, and native save
overwrite confirmation. The Zenity fallback maps `*.*` to `*`, expands ASCII
case variants, broadens non-ASCII letters to `*`, and broadens long patterns.
The picker opened from native WordPad in Xephyr and showed its filter
selector; end-to-end filter switching and overwrite confirmation still need
qualification. Exact Windows wildcard and non-ASCII case parity are also
unverified. Windows-oracle RichEdit evidence is outstanding. Keep unsupported
RTF destinations/controls and
non-CP1252 code pages explicit; font-specific encodings and extended format
properties should follow exercised application needs. Default formatting now
has separate state, but SCF_WORD remains outside the model. RichEdit
EM_SETSEL/EM_GETSEL and EM_EXSETSEL/EM_EXGETSEL now convert between UTF-16
offsets and the scalar-based edit model; offsets inside a surrogate pair
clamp to its preceding boundary.

The common-dialog adapter now fills `lpstrFileTitle` with the selected leaf
name for A/W calls when the optional caller buffer is large enough. A too-small
title buffer is left untouched to avoid writing past guest memory; Windows
parity for that edge case is not yet qualified.

Common-dialog A strings now decode and encode Windows-1252, including the
0x80–0x9F punctuation range, for initial paths, titles, filters, selected
paths, and custom-filter writeback. Other active ANSI code pages remain
unsupported, and this mapping has not been checked against a Windows oracle.
