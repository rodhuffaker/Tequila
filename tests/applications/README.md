# Application qualification

Small GUI corpus applications live in `lab/corpus`. Larger application
probes are recorded here without treating startup as usability qualification.

## WordPad startup probe (TQ86–TQ89)

Source: `/usr/lib/x86_64-linux-gnu/wine/x86_64-windows/wordpad.exe`, from
Ubuntu `libwine:amd64` version `9.0~repack-4build3` (Wine, LGPL).
SHA256: `a2bddbb8d43eb96b750813ab8f30db847d2b60d2838dd5fcb36348a719157266`.
The executable is AMD64; use a standalone copy in a temporary directory so
Wine's installed DLLs are not loaded implicitly. The binary is not vendored.

```
cargo build -p tequila-cli
mkdir -p /tmp/tequila-wordpad
cp /usr/lib/x86_64-linux-gnu/wine/x86_64-windows/wordpad.exe /tmp/tequila-wordpad/wordpad.exe
target/debug/tequila run --trace --timeout-ms 1000 /tmp/tequila-wordpad/wordpad.exe
```

Before TQ86: exit 126 at `comdlg32.dll!PrintDlgW`, caller RVA `0x3549`.
After TQ86: external timeout (124), without a returned trace. The CLI dumps
its recorder on return, so timeout alone cannot establish application state.
The earlier trace shows `CreateWindowExW` returning zero at RVA `0xbbdb`;
TQ87 resolves that failure by parsing its extended MENUEX class menu.
The main window now receives WM_NCCREATE and enters WM_CREATE, where
`comctl32.dll!CreateStatusWindowW` is unresolved (caller RVA `0x8fb1`, exit
126).
TQ88 creates the status bar successfully. The next CreateWindowExW request
is for `ReBarWindow32` (caller RVA `0x900f`), which fails with error 1407.
WordPad posts quit, refuses main-window creation and exits 0. The trace now
names the class and error in `WINDOW.CREATE.FAILURE`; exit 0 does not imply
successful startup.
TQ89 creates `ReBarWindow32` and completes the zero-image-list RB_SETBARINFO
request. It next reaches `comctl32.dll!CreateToolbarEx` (caller RVA
`0x90ab`, exit 126). Toolbar creation is the next blocker.
WordPad is not yet qualified for editing or visible GUI use.

`--timeout-ms` is a Tequila diagnostic deadline, rather than an external
kill: it returns 124 and, with `--trace`, saves the bounded recorder even
when the guest is blocked or spinning. It ends the host process without
guest teardown. Normal guest completion still returns the guest exit code.

Rufus 4.15 was rejected as the next qualification target: it is UPX-packed
and fails PE delay-import validation before guest execution. It also needs
substantial device support beyond the current runtime's useful GUI scope.
