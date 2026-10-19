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

## Window-close continuation (unqualified save workflow)

Closing the Linux WordPad window after a command-line RTF load previously
exited 126 at `user32.dll!GetWindowPlacement` (caller RVA `0x49c4`). The
runtime now returns the current normal window rectangle in the guest's
44-byte `WINDOWPLACEMENT` layout and checks its length, handle, and memory.
Minimize/maximize placement is not modeled: `showCmd` is reported as
`SW_SHOWNORMAL`. A focused guest fixture exercises initial and moved geometry,
plus invalid length and window handle. A new Linux close probe loaded the
mapped RTF and exited 0 after a window-manager close request; its bounded
trace recorded a `GetWindowPlacement` call and no unresolved imports, failed
window creations, or guest exceptions. This qualifies the close path; it
is not an interactive save qualification.

## Headless WordPad workflow qualification

An ignored, opt-in runtime test (`cargo test -p tequila-runtime
wordpad_selected_open_edit_and_save_probe -- --ignored`) runs the installed
Wine 9.0 AMD64 WordPad binary against the headless display and a scripted
host picker; it is not part of portable CI because that binary is not
vendored. The test cancels the first Open request, checks the document window
remains, then selects a mapped RTF file through the second Open request,
injects text keys, invokes Save, verifies new RTF bytes on the mapped host
path, and starts a second guest process with that saved path. The second
process reads the file and sends `EM_STREAMIN` to the editor while showing
the document title and displays the edited `Sample text zq` in a captured
headless frame (set `TEQUILA_WORDPAD_CAPTURE=/path/to/reloaded.ppm` to save
one). Both processes handle a headless close request and exit normally with
code 0. The test checks no unresolved imports, failed window creations, or
guest exceptions in the bounded event records. This qualifies a basic-RTF
path through the engine without desktop focus or Xephyr. The headless
scripted picker does not qualify Zenity's native dialog; RichEdit formatting
still discards styling.

## Isolated native-picker qualification

The Linux backend was also exercised against real Zenity under a private
Xvfb display (not Xephyr and not the user's desktop). A standalone Wine AMD64
WordPad opened `native2.rtf` through Zenity's location entry, accepted the
keyboard edit `xyzmarker`, saved it with Ctrl+S to the mapped host directory,
and exited normally on a window close request. The host file contains
`{\\rtf1\\ansi Fresh text\\par  xyzmarker}`. A fresh WordPad process
launched with `C:\\native2.rtf` visibly displayed `Fresh text  xyzmarker`
and exited 0. The bounded traces for both runs have no unresolved imports,
failed window creations or guest exceptions. A separate native Open-cancel
probe closed Zenity with Escape, retained WordPad's document window and exited
0 without those errors. The screenshots are temporary scratch artifacts
(`tequila-wordpad/xvfb-full.png`, `xvfb-full-reload.png`); no native UI
automation script is committed. These probes qualify basic RTF text and
existing-file Save, not Save As, file type filters, extension insertion,
formatting preservation or arbitrary GTK desktop environments.

## WordPad Save As to a new mapped path

A focused freestanding guest (`entry_file_dialog_extensions.c`) exercises both
`GetSaveFileNameW` and `GetSaveFileNameA` with a scripted host selection lacking
an extension. The dialog now appends the requested `lpstrDefExt` to the guest
path before writing `lpstrFile`, computes offsets on the final path, and
checks buffer capacity against the extended name. The observed WordPad Save As
request used flags `0x800806`, filter index 1, and default extension `rtf`.

A separate, manually scripted Wine WordPad run on private Xvfb used real Zenity
Save As to choose a new name without an extension in a mapped host directory.
`tequila-saveas-quick.rtf` was created with `Second saveas` in the RTF bytes;
the document title changed to that filename. The saving process exited 0 on a
close request, and a fresh process loading `C:\\tequila-saveas-quick.rtf`
visibly displayed `Second saveas` and exited 0. A native Save As cancellation
left no new file and the separate cancellation process exited normally. The
probe files were removed after verification. This qualifies new-file basic-RTF
Save As and default `.rtf` insertion, not overwrite confirmation after an
extension is appended, filter choices, or preservation of rich formatting. An
exploratory overwrite attempt timed out while GTK's filename completion was
open and did not change the existing file; it is not overwrite qualification.

## Isolated native workflow requalification (Xephyr)

With Xvfb and xdotool unavailable, the basic native workflow was repeated in a
private Xephyr display with Zenity and an XTest keyboard driver. WordPad opened
`native.rtf` through the real picker, accepted typed text, saved the RTF, and
closed with exit code 0. A fresh WordPad process opened the saved file; its
Xephyr frame visibly showed `Fresh text xyzmarker`, and it also closed with
exit code 0. The saved host RTF contains the edited text. The picker trace had
no unresolved imports, failed window creations, or guest exceptions. This
requalifies selected Open, edit, existing-file Save, and fresh-process reopen
on this host. It does not qualify in-picker filter changes or native overwrite
confirmation.
