# pe fixtures

Freestanding PE32+ executables built by MinGW-w64 (an independent Windows
x86-64 toolchain), used to test image mapping and entry-point execution
against files Tequila did not produce. Sources are the `.c` files; the
`.exe` files are committed so tests need no cross compiler, and are rebuilt
with `tools/build-pe-fixtures.sh`.

| fixture | what it checks |
| --- | --- |
| `entry_teb` | the TEB and PEB read through `gs`: stack bounds, ids, image base, process heap, a second thread's own block |
| `entry_procaddr` | `LoadLibrary`, `GetModuleHandle`, `GetProcAddress`, `FreeLibrary` on system DLLs: callable, the import's own address, errors 126 and 127 |
| `entry_tls` | the PE TLS directory: a copy of the template per thread through `gs:[0x58]`, the zero-filled tail, TLS callbacks for the process and each thread |
| `entry_unwind` | walking the stack back with `RtlLookupFunctionEntry`/`RtlVirtualUnwind` on the compiler's own unwind tables, and `RtlRestoreContext` jumping back to a capture |
| `entry_seh` | `RaiseException` and C's `__C_specific_handler` with hand-written scope tables: filters that handle, decline and continue, propagation through a declining frame, a vectored handler |
| `entry_seh_crash` | an unhandled exception ends the process with its code |
| `entry_seh_faults` | hardware faults as exceptions: an access violation (read and write, with the address), an integer divide by zero, an `int3` continued after, a call through a null pointer, a stack overflow |
| `entry_seh_segv` | an unhandled access violation ends the process, saying what and where |
| `entry_setjmp` | `_setjmp`/`longjmp` from any depth, `longjmp`'s value (1 for 0) |
| `entry_regions` | region constructors, `CombineRgn` and the tests on a region, clip regions on a memory DC, `SaveDC`/`RestoreDC`, `FillRgn`, `FrameRgn` |
| `entry_text` | `CreateFont`, `GetTextMetrics`, extents, `GetObject`, `TextOut` with alignment, `DrawText` layout and mnemonics, `GetDeviceCaps`, `MulDiv` |
| `entry_figures` | RECT arithmetic, DC modes, `Polygon`/`Polyline`/`RoundRect`/`Arc`/`Pie`/`Chord`, `InvertRect`, `FrameRect`, `DrawFocusRect`, `DrawEdge`, `StretchBlt`, `StretchDIBits`, `SetDIBits`/`GetDIBits`, `CreateDIBitmap`, `CreateDIBSection` |
| `entry_brushes` | hatch and pattern brushes tiled from the brush origin (`FillRect`, `Rectangle`, `Ellipse`, `PatBlt`), `GetObject` on brushes, dashed and dotted pens |
| `entry_const` | entry point runs and its 32-bit return value is preserved |
| `entry_reloc` | absolute addresses in `.data` are correct only if base relocations were applied |
| `entry_stack` | the guest stack is the size the header asks for, aligned, and writable end to end |
| `entry_imports` | calls `ExitProcess(3)`, then would return 0: exit-through-an-import, or an unresolved import when nothing implements it |
| `entry_import_calls` | calls two imports (0 and 7 arguments) through a real IAT, so binding, stubs and stack arguments are exercised end to end |
| `entry_exit` | `ExitProcess` from several frames deep: the exit code is its argument, and nothing after it runs |
| `entry_memory` | virtual memory, heaps and last-error through kernel32; exits with a bitmask of self-checks that failed (0 = all passed) |
| `entry_handles` | the handle model through kernel32: events, `DuplicateHandle`, pseudo-handles, per-handle access and attributes, named-object lifetime; exits with a bitmask of failed self-checks |
| `entry_files` | files, devices, directories and stdio through kernel32 against a directory mapped as `C:` (which the harness prepares): name case, dispositions and error codes, shared position, append, current directory, extended paths, escape attempts, a 2.5 MB round trip; exits with 0, or 1 + the first failed check, and prints each failure to stderr |
| `entry_threads` | threads, waits, mutexes, semaphores, events, TLS and per-thread state through kernel32, with races built to expose a non-exclusive mutex or a wait-for-all that consumes early; exits with 0, or 1 + the first failed check |
| `entry_thread_exit` | `ExitProcess` from a secondary thread while the main thread is blocked forever |
| `entry_thread_sleeper` | the main thread returns while another sleeps for ten minutes: the process ends at once |
| `entry_thread_spinner` | a thread that never calls into Tequila outlives the main thread: it is reported as abandoned |
| `entry_unimplemented` | calls `user32!FlashWindow`: a stable stand-in for "an import nothing implements" as more behaviors arrive |
| `entry_imports_multi` | imports from three DLLs; the parser must agree with `objdump` |
| `entry_multibyte_utf8` | real `MultiByteToWideChar(CP_UTF8, ...)` on "caf\xC3\xA9" ("café") must decode the two real UTF-8 bytes into one UTF-16 code unit (U+00E9), not the byte-wise Latin-1 approximation the other code pages here use; both the NUL-terminated and explicit-byte-count forms; exits with 42, or `__LINE__` of the first failed check |
| `entry_cat` | TQ18's exhibit of useful work, not a self-check: a real `cat`, reading its own command line (`GetCommandLineA`, tokenized by hand) and concatenating the named files to standard output; exits with the count that could not be opened, or 1 with no names given |
| `entry_registry` | the registry through advapi32 (TQ19): open/create/close keys under `HKEY_CURRENT_USER`, get/set/delete `REG_SZ` and `REG_DWORD` values, a value shared between two handles on the same key, a too-small query buffer, a key with subkeys refusing to delete; exits with 0, or 1 + the first failed check |
| `entry_environment` | environment variables through kernel32 (TQ20): get/set/delete (case-insensitive), `GetEnvironmentStrings`'s block, `ExpandEnvironmentStrings`, too-small buffers, invalid names; if the host set `PRESET` (`tequila run --env`), it must be exactly `from env`; exits with 0, or 1 + the first failed check |
| `entry_window` | windows and messages through user32 (TQ21), nothing drawn: class registration, `WM_NCCREATE`/`WM_CREATE` and their `CREATESTRUCT`, window text via `DefWindowProc`, window longs and extra bytes, sent and posted messages, a post from another thread waking `GetMessage`, parent/child destruction order, `WM_CLOSE` → `PostQuitMessage` → `WM_QUIT`, an ANSI caller with a Unicode window; exits with 0, or 1 + the first failed check, and makes that exit from inside a window procedure |
| `entry_window_threads` | messages between threads (TQ22a): cross-thread `SendMessage` run on the owning thread, two threads sending to each other, `ReplyMessage`/`InSendMessage`, `SendMessageTimeout` timing out, `SendNotifyMessage`, cross-thread text and `DestroyWindow`, `MsgWaitForMultipleObjects`/`WaitMessage` waking on new input, a thread's end destroying its windows and releasing a sender blocked on it; exits with 0, or 1 + the first failed check |
| `entry_paint` | painting (TQ22b/c): window/client geometry and system metrics, `WM_PAINT` for shown windows only, parent before child, `BeginPaint` erasing with the class background, `FillRect` with solid/stock/system-color brushes, a child painting inside its parent, `GetDC`/`ReleaseDC`, `InvalidateRect`/`ValidateRect`/`GetUpdateRect`; exits with 0, or 1 + the first failed check. What it draws is checked pixel by pixel through the headless display |
| `entry_draw` | GDI drawing (TQ22d): created and stock pens, `SelectObject`'s returned object, `MoveToEx`/`LineTo` (end point excluded), `Rectangle` with a pen and brush and with the null pen, `SetPixel`/`GetPixel`, `SetTextColor`/`SetBkColor`/`SetBkMode`, `TextOutA`/`W`, `GetTextExtentPoint32A`; exits with 0, or 1 + the first failed check. Its pixels are checked through the headless display |
| `entry_window_place` | placement and the display host (TQ22e): `WM_SIZE`/`WM_MOVE` after `WM_CREATE`, `MoveWindow`, `SetWindowPos` with `SWP_NOMOVE`/`SWP_NOSIZE`, then a resize, move and close played by the test through the headless display (`WM_SIZE` and a `CS_HREDRAW` repaint, `WM_MOVE`, `WM_SYSCOMMAND`/`SC_CLOSE` → `WM_CLOSE` → destroyed); exits with 0, or 1 + the first failed check |
| `entry_gui_hello` | TQ22e's exhibit, not a self-check: an ordinary Win32 GUI program ("Hello from Tequila": banner, text, shapes, its client size, what you type, and a red mark where you click) that runs until its window is closed, then exits 0. `tequila run --display linux` shows it on the desktop |
| `entry_input` | keyboard, mouse, focus and activation (TQ22f): `ShowWindow` activating and focusing, `SetFocus`'s messages, then injected typing ("Hi" with Shift), mouse moves over a parent and child, a click that captures the mouse and drags outside the child, a wheel notch, and Alt+F4; checks message order, `lParam` bits, client coordinates, `GetKeyState`, `GetCursorPos` and `WM_CAPTURECHANGED`; exits with 0, or 1 + the first failed check |
| `entry_timers` | timers (TQ23): a window timer's `WM_TIMER` at its interval, a thread timer's `TIMERPROC` called by `DispatchMessage`, killing and restarting, a zero interval clamped, `MsgWaitForMultipleObjects`/`WaitMessage` waking for a timer, and a forged `WM_TIMER` that calls nothing; exits with 0, or 1 + the first failed check |
| `entry_window_query` | the window tree and classes (TQ23): `GetParent`, `GetWindow` in Z-order, `IsChild`, `EnumChildWindows`/`EnumWindows` (and stopping early), `FindWindow`, `GetClassName`, `Get`/`SetClassLongPtr` (shared by the class, extra bytes included), `GetDlgCtrlID`/`GetDlgItem`, system cursors and icons, `SetCursor`, `MessageBeep`; exits with 0, or 1 + the first failed check |
| `entry_dialog` | dialog boxes (TQ45): `DIALOG` and `DIALOGEX` resources, dialog units and geometry, modeless and modal dialogs (the owner disabled meanwhile, `EndDialog`'s result, `WM_QUIT` re-posted), what the `DLGPROC`'s return value means, `DWLP_USER`, `IsDialogMessage` (Tab, Enter, Escape, a control that wants all keys), `DM_SETDEFID`, `WM_NEXTDLGCTL`, `WM_CLOSE` becoming `IDCANCEL`, tab and group order, the `Get/SetDlgItem*` calls, `EnableWindow`, a template with a control that cannot be made, and owners destroying what they own; its controls are a class the guest registers, so that it tests the dialog and not the controls (a template naming a class that does not exist fails to create); exits with 0, or 1 + the line of the first failed check |
| `entry_controls` | the standard controls (TQ46): `STATIC` (text, `WM_GETDLGCODE`, ANSI and Unicode callers), `BUTTON` (push, default push, check box, three-state, radio groups, group box: `BM_CLICK`, the mouse pressing, dragging off and back and releasing, the space bar, `BM_SETSTYLE`, `CheckDlgButton`/`CheckRadioButton`, disabled buttons, `WM_COMMAND` to the parent), `EDIT` (typing, backspace, delete, arrows, selection, `EM_*`, limits, read-only, number, uppercase, password, `EN_*` notifications, a Unicode control given ANSI text), and a dialog of real controls (initial focus and default button, Tab, Enter on a button and on an edit control, `DM_SETDEFID`, radio buttons, a modal dialog ended by its OK button); leaves its window showing, and the runtime test checks pixels of it; exits with 0, or 1 + the line of the first failed check |
| `entry_gui_form` | TQ47's exhibit, not a self-check: an ordinary Win32 program with a registration form (a `DIALOG` of a static, an edit control, a list box of plans (TQ48), a billing drop-down (TQ49), a check box, a group box with two radio buttons, OK as the default button and Cancel) run with `DialogBoxParamW`, then a window that shows what was entered and stays until closed; cancelling exits 3 and closing the result window exits 0. The runtime test fills the form in through the headless display (typing a name, a click on a list item, a click that drops the billing list down and a click on its pop-up's own surface, Tab, the space bar, a click on a radio button inside the group box, Enter) and checks the title the program builds from what it read back; `tequila run --display linux` shows it on the desktop |
| `entry_lists` | scroll bars and list boxes (TQ48): the `SCROLLBAR` control (`SBM_*` and `SetScrollInfo` and friends, clamping to `max - page + 1`, arrows, paging and thumb dragging telling the parent with `WM_HSCROLL`/`WM_VSCROLL`, that the bar does not move by itself, the keyboard, a disabled bar, an ordinary window's bars kept but not drawn) and the `LISTBOX` control (`LB_*` adding, inserting, deleting, sorting, finding, selecting, scrolling, item data and rectangles, `LB_ITEMFROMPOINT`; the mouse, dragging, the keyboard, type-ahead, the wheel; a list's own scroll bar; single, multiple and extended selection; `LBN_*` only for `LBS_NOTIFY`; ANSI and Unicode callers), and a dialog holding both; leaves its window showing, and the runtime test checks pixels of it; exits with 0, or 1 + the line of the first failed check |
| `entry_combos` | the combo box (TQ49) in its three styles: the height the window keeps to, the `CB_*` messages, the edit control and list it is made of, dropping down (a pop-up list owned by the combo box, holding the mouse, with the keyboard, F4, Enter, Escape, a click outside and losing the focus), the `CBN_*` notifications in Windows' order, the edit control's own events, a simple combo box's always-showing list, sorting, ANSI and Unicode callers, a combo box without a kind refused, and a dialog with two of them tabbed through (a list one takes the focus itself, an editable one passes it to its edit control, and Tab goes on from inside it); leaves its window showing, and the runtime test checks pixels of it; exits with 0, or 1 + the line of the first failed check |
| `entry_msgbox` | `MessageBoxA`/`W`/`Ex` (TQ50): a modal box cannot be acted on by the guest, so a thread timer whose `TIMERPROC` the box's own message loop dispatches inspects it (class `#32770`, caption, text, icon, buttons, default button and focus, the owner disabled) and presses a button or tries to close it; covers every button set, `MB_DEFBUTTON1`-`4`, the icons, an untitled box being "Error", the close box and Escape (ignored without a Cancel button, `IDOK` for a lone OK), Enter pressing the default button, a long text wrapping, `MessageBoxW`, and an invalid owner; exits with 0, or 1 + the line of the first failed check |
| `entry_dialog_keys` | menus on dialogs and the dialog keyboard (TQ51): a `DIALOG` with a `MENU` (the bar, the window's size with it, `SetMenu`/`GetMenu`/`DrawMenuBar`, menu items and commands, modal and modeless), `IsDialogMessage`'s arrow keys (round a radio group, wrapping, and left alone by a control that asks for them), mnemonics (Alt and a letter pressing a button, toggling a check box, choosing a radio button, a label passing the focus on), and the chosen radio button being the one Tab stops at. Run with `host` on its command line, its modal dialog waits for the display, and the runtime test presses Alt+G, clicks a radio button, presses Down and Alt+L and chooses File then Exit with the mouse; exits with 0, or 1 + the line of the first failed check |
| `entry_winbars` | the scroll bars of ordinary windows (TQ52): `WS_VSCROLL`/`WS_HSCROLL` taking room from the client area (`GetClientRect`, `AdjustWindowRect`), `SetScrollInfo`/`SetScrollPos`/`SetScrollRange` showing and hiding a bar (nothing to scroll: hidden, unless `SIF_DISABLENOSCROLL`; something to scroll: shown, even on a window made without one) with a `WM_SIZE` each time, position clamping, `ShowScrollBar` (`SB_HORZ`/`SB_VERT`/`SB_BOTH`), invalid window and bar errors, and a child's bars leaving its parent alone. Run with `host` on its command line it scrolls as programs do (answering `WM_VSCROLL`/`WM_HSCROLL` with `SetScrollInfo` and showing the positions in its title) and the runtime test uses its bars with the mouse: an arrow, the track, a dragged thumb, on both bars, and checks the pixels left behind; exits with 0, or 1 + the line of the first failed check |

None of them use the C runtime: the entry point is `entry`, not
`mainCRTStartup`, since the CRT needs imports and a TEB.

Each `.exe` also has a `.imports` file: its import table as reported by
binutils' `objdump -p` (`<dll> iat=<FirstThunk RVA>`, then one
`<function> hint=<n>` line each). The parser's tests compare against it, so
Tequila's reading of an import table is checked against a tool it does not
share code with.

## `dll/`: application DLLs

A small dependency graph for testing DLL loading, built by the same script.
Every DLL's `DllMain` reports through `Sleep(marker + reason)`, so a test
that binds `Sleep` to a recorder observes the exact order of initialization,
entry and detach.

| module | what it checks |
| --- | --- |
| `libbase.dll` | leaf DLL; exports by name and by ordinal; imports a system function (`GetTickCount`) through its own IAT |
| `libmid.dll` | imports `libbase`; its `DllMain` returns FALSE unless `libbase` is already initialized, so a wrong order fails the load |
| `libfwd.dll` | forwarder exports: two to `libbase`, one to a system function (`kernel32.Sleep`) |
| `libbad.dll` | `DllMain` returns FALSE on attach |
| `libcyca.dll` / `libcycb.dll` | import each other; each `DllMain` calls the other |
| `libpure.dll` | imports nothing; usable with only the built-in behaviors |
| `app_chain` / `app_mid` | executables through `libmid` (`app_mid` imports only `libmid`, so `libbase` is discovered after it but must initialize first) |
| `app_fwd` / `app_ordinal` / `app_cycle` / `app_bad` / `app_pure` | forwarders, an import by ordinal, the cycle, a failed load, and a DLL used with only built-in behaviors |

`entry_resources.c` + `entry_resources.rc` exercise module lookup and embedded
resource discovery/loading, including named resources, numeric and textual IDs,
languages, byte contents, sizes, and invalid lookups. The fixture builder uses
MinGW `windres` to compile the resource tree before linking the executable.

The resource fixture also covers `LoadStringA/W`: copies, truncation, Unicode
pointer return, empty slots, block boundaries, embedded NULs, accented text,
and invalid output pointers.

`entry_menus.c` + `entry_menus.rc` exercise menu data through user32:
creation, insertion, strings, checked/disabled states, command and position
lookup, submenu detachment versus deletion, and independent loads of a nested
classic MENU resource. Menus are not rendered by this fixture.

`entry_menu_ui.c` creates a window with a menu, checks attachment and client
geometry, then runs a bounded message loop. Its runtime test injects headless
mouse and Escape events, checks rendered menu/popup pixels and restoration,
verifies disabled-item suppression and client coordinates, and selects a
command that destroys the window and its attached menus.

`entry_menu_navigation.c` is driven by headless mouse and keyboard events. It
checks nested popup selection, disabled/separator skipping, arrow and Home/End
navigation, Left/Escape retreat, Enter dispatch, Alt mnemonics, and suppression
of menu-consumed key releases. Its timer bounds failures instead of hanging.

`entry_accelerators.c` + `.rc` verify in-memory and resource accelerator tables,
copying, load counts, synchronous translation, character versus virtual keys,
and menu callbacks that disable an item or destroy the target window.
`entry_accelerator_exit.c` reuses the fixture and exits from WM_INITMENUPOPUP
to verify that the callback exit reaches the runtime.

## Driving a GUI fixture from a test

A fixture that shows windows waits for input, so a test plays the person at
the display: it injects keys, clicks and window events through the headless
display (`tequila_display_headless`) while the program runs. Use
`run_hosted` in `crates/tequila-runtime/src/tests.rs`, not a hand-made
thread: it runs the script on a thread beside the program, and if the script
fails (a panic, a timeout waiting for a window) it stops the program at once
with `Registry::abort`, so the failure is reported instead of the test
hanging; and if the script finishes but the program does not, it stops the
program after a grace period and fails saying so. It returns how the program
ended, what the script returned, and the display, for what was left on it.
A fixture can tell it is being driven by a word on its command line
(`entry_dialog_keys` waits for the real menu when given `host`).

The milestone program is in `lab/corpus/tqdraw`, not here; its test is
`the_milestone_drawing_program_is_used_like_a_person_would`.

`entry_richedit_paragraph` checks PARAFORMAT/PARAFORMAT2 alignment, indents,
tab stops, mixed selections, paragraph split/join inheritance, RTF output,
empty final paragraphs and malformed structure rejection.


`entry_richedit_roundtrip` checks imported bold/font and paragraph properties,
mixed CP1252/Unicode input, byte retention before editing, dirty-state/default
format separation, and supported text/format preservation after edit/save and
reopening the saved bytes in a fresh control.

`entry_file_dialog_custom` verifies `OPENFILENAMEW` custom filters: the
zero-valued custom index, standard-filter index mapping, custom pattern
writeback, and selecting the updated custom filter in a second dialog call.
