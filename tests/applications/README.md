# Application qualification

Small GUI corpus applications live in `lab/corpus`. Larger application
probes are recorded here without treating startup as usability qualification.

## WordPad probes (TQ86–TQ92)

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
`0x90ab`, exit 126). Toolbar creation is the next blocker at this stage.
TQ90 adds CreateToolbarEx with PE bitmap strips. TQ91 adds ComboBoxEx32,
the startup-facing RichEdit20 class, a minimal in-memory IStorage interface,
font enumeration callbacks, qsort, _wcsdup, registered window messages and
DragAcceptFiles. Both resource-backed toolbars and both ComboBoxEx controls
are created; WordPad loads RICHED20.DLL through Tequila's built-in module
name, creates its editor, and creates the main window at HWND 0x10010.
It enumerates fonts and enters its message loop, presenting frames until
the 1-second diagnostic timeout returns 124. The trace has no unresolved
imports, failed window creations or guest exceptions before timeout.

This establishes startup only. RichEdit remains a plain edit control, with
EM_STREAMIN/EM_STREAMOUT support for text and basic RTF (formatting is
discarded). Those stream paths are unit-tested but WordPad document open/save
is not yet qualified. IStorage supports named in-memory streams but does not
serialize them to files. Menus, printing, dialogs, drag/drop and visible
interactive use remain unqualified.

The `entry_richedit_stream` guest fixture exercises basic RTF import and
export through RichEdit messages; `entry_storage` exercises the in-memory
storage stream vtables. These isolate and verify those APIs but do not
qualify WordPad's complete file dialog and persistence flow.

The open/save common-dialog imports now resolve to a cancel-only behavior:
they report user cancellation without presenting a picker. This lets the app
survive those commands, but file selection and durable saving still need a
host-backed dialog.

A command-line load probe maps `C:` to the sample directory and passes
`C:\\sample.rtf`. WordPad opens and reads the file, sends its RTF through
`EM_STREAMIN` (33 characters), rebuilds its recent-file menu and reaches the
message loop. It times out diagnostically with no unresolved imports, window
creation failures or guest exceptions. This verifies command-line RTF load;
interactive file selection, editing, and save-to-file are still outstanding.
`--timeout-ms` is a Tequila diagnostic deadline, rather than an external
kill: it returns 124 and, with `--trace`, saves the bounded recorder even
when the guest is blocked or spinning. It ends the host process without
guest teardown. Normal guest completion still returns the guest exit code.

Rufus 4.15 was rejected as the next qualification target: it is UPX-packed
and fails PE delay-import validation before guest execution. It also needs
substantial device support beyond the current runtime's useful GUI scope.

## File-dialog continuation (2026-10-06)

Linux sessions now use Zenity for single-file Open and Save As selection:

```
target/debug/tequila run --display linux --trace --drive C=/tmp/tequila-wordpad /tmp/tequila-wordpad/wordpad.exe
```

Install/provide `zenity` on the host PATH. Files must be selected inside a
mapped drive. The host returns Linux paths; the runtime converts them to
Windows paths through that namespace. Headless sessions and unavailable
pickers retain cancellation behavior. Filters/default extensions are not
implemented yet, so enter the desired extension explicitly for Save As.

All workspace tests pass, including successful ANSI/Unicode selection,
short output buffers and namespace translation. A fresh bounded headless
startup probe returned 124 in the message loop with no unresolved imports,
window-creation failures or guest exceptions in the trace. These checks do
not establish native-picker UI behavior or durable WordPad saving. The next
qualification remains selected open, text edit, save to a mapped path, and
reload in a fresh process; report any first failing behavior before extending
the runtime.
