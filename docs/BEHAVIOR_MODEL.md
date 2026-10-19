# Tequila Behavior Model

See `TEQUILA_DEVELOPMENT_PLAN_v0.1.md` for full context.

## Import/Behavior Resolver

The boundary between Windows ABI names and Tequila's internal semantic
model. Example:

```text
USER32.dll!CreateWindowExW
             |
             v
       ABI Translation
             |
             v
        WINDOW.CREATE
```

Initial behavior vocabulary may include:

```text
MEMORY.ALLOCATE
MEMORY.PROTECT
FILE.OPEN
FILE.READ
FILE.WRITE
OBJECT.CLOSE
THREAD.CREATE
THREAD.WAIT
WINDOW.CREATE
REGISTRY.QUERY
MODULE.LOAD
```

Do not attempt to design thousands of behaviors in advance. Actual
applications should drive vocabulary growth.

## Observability

Every significant Tequila operation must produce a structured event with
at minimum:

```text
event_id
parent_event_id
timestamp
process
thread
module
caller
behavior
arguments
result
last_error/status
state_before
state_after
host_operation
duration
```

An always-on bounded in-memory flight recorder freezes and persists
relevant history on crash, anomaly, or explicit diagnostic request.
Internal telemetry is structured data; human-readable logs are renderings
of that data.

## Windows Behavioral Oracle

Formalized differential testing runs a single behavioral probe against
both Windows and Tequila:

```text
             PROBE
            /     \
           /       \
      Windows     Tequila
           \       /
            \     /
              DIFF
```

Comparisons cover more than return values: HRESULT, NTSTATUS,
GetLastError, memory mutations, handle state, filesystem side effects,
registry side effects, messages, callbacks, object lifetime, exceptions,
and relevant timing/order.

Evidence classifications:

```text
DOCUMENTED
WINDOWS_OBSERVED
MULTIPLE_WINDOWS_OBSERVED
EXISTING_TEST
INFERRED
APPLICATION_OBSERVED
```

Never silently promote inference into behavioral truth.

## Import Resolution (implemented)

`tequila-runtime`'s `Registry` is the resolver's table. A key is an ABI
symbol exactly as an import table spells it (DLL name, case-insensitive
with `.dll` implied, plus function name); a value is a named behavior, the
number of arguments the Windows function takes, and an adapter that reads
those arguments from a Win64 call, performs the behavior, and sets the
result. Several DLL names can map to one behavior. Registering a symbol
twice is a panic, not an override.

Running an image binds every import: each IAT slot is pointed at a small
generated stub that enters the handler for its behavior. Nothing is
refused up front. An import with no behavior gets a stub that records
`IMPORT.UNRESOLVED`, stops the guest with status `0xC0000139`, and makes
`run_entry_point` fail naming the DLL and function; an application that
declares many imports but calls few runs as far as what it calls exists.

Events, in order, for one run: `IMPORT.BIND` (counts, and every symbol
left unresolved), `STACK.CREATE`, `ENTRY.CALL`, then one event per import
call named for its *behavior* (not the Windows function), with the ABI
symbol, the argument values, the caller's RVA, the result and the duration,
each a child of `ENTRY.CALL`, and finally `ENTRY.RETURN`.

Handlers are safe Rust. The unsafe register discipline (Win64 requires RSI,
RDI and XMM6-XMM15 preserved, which System V does not) lives in
`tequila-abi`'s dispatcher, and a handler requests a guest exit with
`ImportCall::request_exit` rather than unwinding through guest frames.

## Handles and Objects (implemented)

```text
guest HANDLE --(HandleTable, per process)--> HandleEntry
                                               |- access granted to this handle
                                               |- attributes (inherit, protect-from-close)
                                               '- ObjectRef --(ObjectManager)--> object
```

Observable Windows handle semantics are reproduced without copying
Windows' internal handle table.

- The **ObjectManager** is the authority: each object has an `ObjectId`, a
  type, a reference count and an optional name. It is dropped, and its name
  freed, when the last `ObjectRef` goes. Named lookup is case sensitive and
  atomic with creation.
- A **HandleTable** belongs to one process. A handle entry is not an object:
  it is one reference plus that handle's own access and attributes. Closing
  a handle drops a reference. Two handles in one table, or in two processes'
  tables, can refer to one object with different values, access and
  attributes.
- A **HandleEncoding** is the Windows personality: it decides the numbers
  guest code sees (multiples of four, first value four, `(HANDLE)-1` and
  `-2` as pseudo-handles). The table works in slots. Pseudo-handles are never
  entries; they are recognized by the encoding, and each behavior decides
  what they mean for it.
- `duplicate` works between tables (they need only share a manager), and
  `inherit_into` is what process creation will use.
- Every creation, duplication, use, invalid use, close and destruction is a
  typed `KernelEvent`; the runtime turns them into `OBJECT.*` and
  `HANDLE.TABLE.*` events that are children of the guest call that caused
  them, so a trace explains *why* a handle appeared or an object died.

## Files and the Filesystem Namespace (implemented)

```text
guest path --parse--> normalized Windows path --resolve--> host path
   "c:/Data\..\data\Input.txt"     C:\data\Input.txt        /host/dir/data/Input.TXT
                          (tequila-fs: pure)     (drive map + case-insensitive walk)
                                                          |
                                                          v
                            File object (position, append) --HostFile--> host
```

- `tequila-host` defines `HostFiles`/`HostFile` in host terms only: host
  paths, host errors, positional reads and writes, the standard streams and
  the null device. A backend (`tequila-host-linux`) implements them; the core
  never touches Linux.
- `tequila-fs` is the Windows namespace. `parse` applies path rules (pure,
  table-tested); a `Namespace` says which host directory each drive letter is
  (only mapped drives exist); `resolve` walks a parsed path through the host,
  matching case-insensitively and refusing any component that could reach
  outside the drive.
- A `File` kernel object holds the open host file and the position, so
  handles made by `DuplicateHandle` share it. Access rights live on the
  handle, so a read-only handle to a writable file cannot write.
- The adapters (`behaviors/file.rs`) turn create/open dispositions into open
  modes and failures into Windows error codes.

## Threads, Waits and the Process Lifecycle (implemented)

- A guest thread is a host thread running guest code on a guest stack of its
  own; `ExitThread` and `ExitProcess` reuse the guest-exit mechanism that
  unwinds guest frames back to the call that started them. What belongs to a
  thread (its id, last-error, which event its calls are children of) lives in
  thread-locals, so a trace attributes every call to its thread, and a
  thread's first event is caused by the `CreateThread` call that made it.
- One **dispatcher** (a lock and a condition variable) guards all waitable
  state: events, mutexes, semaphores, thread and process objects. Every
  change wakes waiters, who re-examine what they wait for. Wait-for-all takes
  every object atomically or none; a mutex whose owner ends is abandoned;
  and shutting the dispatcher down wakes every wait and sleep at once.
- Ending the process (`ExitProcess` from any thread, or the main thread
  returning) shuts the dispatcher down, joins the other threads for a grace
  period, and only then sends `DLL_PROCESS_DETACH`. A thread that cannot be
  stopped is abandoned and everything it could touch is leaked, never
  unmapped underneath it.

## A Useful Console Application (implemented, TQ18)

Campaign 1's final qualification asks for observable useful work, not only
self-checks. That needs a way in: `GetCommandLineA`/`W` return the process's
command line, `tequila run <path> [-- args...]` assembles it from what it
was given (the image path as invoked, then each argument after a literal
`--`, quoted so a word containing whitespace or a quote round-trips), and
allocates it on the process heap the first time either encoding is asked
for, at the same address on every later call, as Windows does.

`tests/pe/entry_cat.c` is the exhibit: a freestanding `cat`, built
independently by MinGW, that reads its own command line, tokenizes it by
hand (there is no CRT to do it, so no argc/argv either), and concatenates
each named file to standard output through `CreateFileA`/`ReadFile`/
`WriteFile`, exiting with the count that could not be opened. It exercises
command-line parsing, file I/O and the standard streams together, doing
real work rather than reporting a bitmask of self-checks.

## The Registry (implemented, TQ19, Campaign 2 begins)

"Expose the Windows registry namespace without recreating an enormous
Windows registry. Begin with an effectively empty logical registry"
(`TEQUILA_DEVELOPMENT_PLAN_v0.1.md` §13). `tequila-registry` is a small,
host-independent crate — no persistence, no host filesystem, nothing
Linux-specific — holding exactly that: the five predefined roots
(`HKEY_CLASSES_ROOT`, `_CURRENT_USER`, `_LOCAL_MACHINE`, `_USERS`,
`_CURRENT_CONFIG`) and, under them, only what an application creates for
itself. A key's subkeys and values are matched case-insensitively and
shared by every handle opened on it, exactly as files are shared by
duplicated handles (`docs/BEHAVIOR_MODEL.md`'s Files section); the split
mirrors that one too, between a pure tree (`tequila_registry::Key`, no
Windows byte-level encoding) and the ABI adapter that turns `HKEY`s,
`REG_*` type codes and ANSI/wide value payloads into it and back
(`tequila-runtime`'s `behaviors/registry.rs`).

A `HKEY` is a kernel object like any other: `tequila-objects` gained a
`Key` object type (`RegistryKey`, wrapping the tree node) that goes through
the same `ObjectManager`/`HandleTable` every other handle does, so
`RegOpenKeyEx`/`RegCreateKeyEx`/`RegCloseKey` needed no new handle
machinery, only a new object to point one at. The five predefined roots
are not handles at all — closing one is documented to do nothing, since
they were never really opened — so they are recognized directly by their
fixed constants (`0x8000_0000`..) before any handle lookup happens.

Registry functions are unlike most of kernel32: they return their error
code directly (`LSTATUS`, `0` for success) rather than a `BOOL` plus
`GetLastError`, and this is carried through faithfully — no adapter here
touches the thread's last-error value.

`tests/pe/entry_registry.c` exercises it the way `entry_handles.c` and
`entry_files.c` exercise their own foundations: open/create/close, get/set/
delete a value, a key with subkeys refusing to delete, and a value visible
through a second handle on the same key — a self-checking guest, not
useful work, since Campaign 2 is building the next layer of foundation
before its own "useful application" milestone.

## Environment Variables (implemented, TQ20)

A process's environment is part of its `ProcessState`, like its command
line: a case-insensitive map from name to value, keeping each name's
as-set spelling. It starts with exactly what `tequila run --env
NAME=VALUE` gave it, and by default that is nothing. A real Windows
process inherits its parent's environment; Tequila has no Windows parent
to inherit from, and deriving `PATH` or `TEMP` from the Linux host would be
inventing values no application has asked for yet. The ledger records this
as a Tequila-specific divergence.

`tequila-runtime`'s `behaviors/environment.rs` implements
`Get`/`SetEnvironmentVariable`, `GetEnvironmentStrings{,W}` with
`FreeEnvironmentStrings{A,W}` (a heap-allocated snapshot, released through
the process heap like any other allocation), and
`ExpandEnvironmentStrings`, the other half of TQ19's `REG_EXPAND_SZ`.
Buffer sizing follows the documented two-call idiom `GetCurrentDirectory`
already uses, apart from `ExpandEnvironmentStrings`, which counts the
terminator in its return value.

`tests/pe/entry_environment.c` is a self-checking guest in the same style
as `entry_registry.c`. Its last check looks at `PRESET` only when it is
set, so the same fixture proves, both in-process and through the CLI, that
a starting variable reaches the guest unchanged.

## Windows and Messages (implemented, TQ21)

The first USER work in Campaign 2 covers the windowing model with nothing
drawn: classes, windows, window procedures and message queues. There is
no host display capability yet, because nothing needs a pixel yet
(`docs/ARCHITECTURE.md`: host capabilities are defined "as actual
requirements emerge").

`tequila-window` is the pure model, host-independent in the same way as
`tequila-registry`. It holds registered classes (case-insensitive names,
atoms from `0xC000`), the window tree (owner thread, parent, styles, text,
procedure, extra bytes) and one posted-message queue per thread, along
with the pending quit request. It knows nothing of `WNDCLASSEX`,
`CREATESTRUCT` or `MSG` layouts, and it never runs guest code.
`tequila-runtime`'s `behaviors/window.rs` is the user32 adapter over it.

A window procedure is called from inside an import handler as a nested
Win64 call on the guest's own stack. `tequila-abi` already supported that
and tested it (`callbacks_can_reenter_the_trampoline`). Three rules keep
it sound:

- The window system's lock is never held while guest code runs, since a
  window procedure calls straight back into user32.
- A guest exit inside a window procedure (`ExitProcess`, or an
  unimplemented import) returns from the nested call marked "exited". The
  handler that made that call then asks to exit in turn, so exits pass
  outward and no abandoned guest frame is ever resumed. `entry_window.c`
  ends by exiting from inside its own window procedure to prove it.
- While a window procedure runs, the calls it makes are recorded as
  children of the call that sent the message. The trace therefore shows,
  for example, `DefWindowProcA` under the `CreateWindowExA` whose
  `WM_NCCREATE` it handled.

`GetMessage` waits through the dispatcher, the same single wait mechanism
every kernel wait uses. A post from another thread wakes it, and so does
the end of the process. Posting takes the dispatcher's lock and then the
window system's, in that order and nowhere the other way round.

Text in messages follows the window's encoding. A class registered through
a `W` function makes Unicode windows, and `SendMessageA`/`SetWindowTextA`/
`CreateWindowExA` aimed at one (or the reverse) have their text converted,
as on Windows. Posted messages are not converted, also as on Windows.

### Messages between threads (TQ22a)

A window belongs to the thread that created it, and its procedure runs
only on that thread. `SendMessage` to another thread's window therefore
does not call the procedure itself. It queues a *sent* message in the
owning thread's queue (`tequila_window::Sent`, separate from posted
messages) and waits for the answer. The owning thread runs sent messages
whenever it looks at its queue: in `GetMessage` and `PeekMessage` (before
any posted message), in `WaitMessage`, and while it is itself waiting for
the answer to a send of its own. Running them in that last place is what
lets two threads send to each other without deadlocking, as on Windows.
It also means a guest's window procedure can run nested inside another of
its user32 calls, as Windows allows.

The answer travels back through `WindowSystem`'s reply table, written
under the dispatcher lock so the waiting sender wakes. `ReplyMessage`
answers early. `SendMessageTimeout` gives up, withdrawing the message if
nothing has started on it and dropping any later answer. When a thread
ends, everything still waiting on it is answered 0, and its windows go
with it.

Queue waits use the dispatcher like every other wait. `WaitMessage` is a
condition wait on "new input", and `MsgWaitForMultipleObjects` adds the
thread's queue to an ordinary kernel wait as one more `Waitable`, so a
mix of handles and window messages needs no second waiting mechanism.
"New" follows Windows: posted input stops being new once the thread looks
at its queue, while a sent message stays new until it has run.

`tests/pe/entry_window_threads.c` covers all of this with real threads.

## Displays and Painting (implemented, TQ22b/c)

The display is a host capability like memory and files. `tequila-host`'s
`DisplayHost` trait is small on purpose: surfaces (create, resize, title,
show, destroy) and presenting finished BGRA8 frames. What a Windows
window *is* stays in `tequila-window`, and no window system's semantics
leak upward. The first backend is `tequila-display-headless`. It is a
supported backend, not a test double: it keeps every surface's last
frame, so tests (and, later, comparisons with real Windows) read exactly
what a program drew, with no desktop needed. A visible Linux backend
comes next, behind the same trait.

Tequila draws every pixel itself, in `tequila-gdi`'s software `Bitmap`.
Every host therefore shows identical pixels for the same program, and a
frame hash in the trace stands for exactly what was on screen. One
surface is one top-level window's client area. The non-client area keeps
Windows' geometry (so `GetWindowRect`/`GetClientRect`/`AdjustWindowRect`
agree with Windows), but it is left to the host's own decorations.

The paint cycle follows Windows:

```text
InvalidateRect / ShowWindow        (update region grows; "needs paint")
        │
GetMessage ─► WM_PAINT              (made up, never queued; after posted
        │                            messages and WM_QUIT; parents first)
        ▼
BeginPaint ─► WM_ERASEBKGND ─► DefWindowProc fills hbrBackground
        │     (validates; DC clipped to the update rectangle)
drawing (FillRect, …) into the top-level window's Bitmap
        │
EndPaint ─► DisplayHost::present(frame)   + DISPLAY.PRESENT {hash}
```

A child window draws into its top-level window's bitmap, offset to its own
client area and clipped by every client area above it.
`tests/pe/entry_paint.c` exercises all of it, and the runtime's tests read
its pixels back one by one through the headless display.

### Drawing (TQ22d)

A DC carries Windows' drawing state: the selected pen, brush and font (as
handles; `SelectObject` returns the one it replaced), text and background
colors, background mode, and the current position. The primitives
(`LineTo`, `Rectangle`, `SetPixel`, `TextOut`) rasterize in `tequila-gdi`
following Windows' own pixel rules: a line leaves out its end point, and a
rectangle's outline lies inside it with right and bottom exclusive. Text
uses Tequila's one font, an 8×8 bitmap face. This is enough to show the
text path works end to end, from the guest's string to glyph pixels in
the right place and colors. It is explicitly not Windows' typography,
which needs real font rendering later. `tests/pe/entry_draw.c` exercises
all of it, and the runtime's tests check its pixels.

### A real display (TQ22e)

`tequila-display-linux` is the visible backend. It uses winit (X11 or
Wayland) for windows and softbuffer to put Tequila's finished frames in
them. winit wants its event loop on a thread of its own, and guest
threads must never wait on it, so the backend starts that thread itself.
The `DisplayHost` methods send it commands, and what the user does comes
back through `DisplayHost::set_event_handler` on that thread. The runtime
only queues those events and wakes the dispatcher. The next guest thread
to look at its message queue turns them into Windows behavior
(`behaviors/place.rs`): geometry, repainting, and `WM_SIZE`/`WM_MOVE`/
`WM_SYSCOMMAND` sent to the thread that owns the window. The headless
backend has `inject()`, so the same path is tested with no screen:
`entry_window_place.c` is resized, moved and closed by a test acting as
the user.

`tequila run --display linux` opens real windows. Headless stays the
default, so nothing needs a desktop unless asked. `tests/pe/entry_gui_hello.c`
is the exhibit, an ordinary Win32 program (class, overlapped window,
message loop, `WM_PAINT`) that closes when its window does. It is the
first Windows GUI executable to appear on a Linux desktop under Tequila.

### Keyboard, mouse and focus (TQ22f)

The display host reports input in its own, Windows-neutral terms: a
`Key` named for a US PC keyboard plus its PC scan code and the text it
typed, pointer positions relative to the surface, buttons, wheel notches,
and focus. `behaviors/input.rs` turns these into Windows messages:
`VK_*` codes, Windows' `lParam` bit layouts, mouse messages addressed by
capture or hit test in the target window's own client coordinates, and
`WM_ACTIVATE`/`WM_SETFOCUS`/`WM_KILLFOCUS`. Characters come from the host,
which knows the user's keyboard layout. `TranslateMessage` attaches the
character the host reported for that very key-down message
(`WindowSystem::remember_key_text`) rather than consulting a Windows
keyboard layout Tequila does not have.

Input messages have their own place in a thread's queue: after posted
messages and quit, before paint. The `WM_CHAR` that `TranslateMessage`
posts therefore comes before the `WM_KEYUP` already waiting, as on
Windows. Host input is routed one event at a time as the program retrieves
it, so a `SetCapture` made while handling a button press governs the very
next move. `tests/pe/entry_input.c` checks all of this against injected
input on the headless display. The exhibit, `entry_gui_hello`, shows typed
text and click marks, and was checked on a real X11 desktop with real
(XTEST) keystrokes and clicks.

## Timers and the window tree (implemented, TQ23)

`WM_TIMER`, like `WM_PAINT`, is never queued. `tequila-window` keeps each
timer's owner, window, id, interval, `TIMERPROC` and next due time, in
milliseconds the caller supplies, so the model never reads a clock. It
produces `WM_TIMER` last, after posted messages, quit, input and paint,
for a timer that has fallen due. Queue waits (`GetMessage`, `WaitMessage`,
`MsgWaitForMultipleObjects`) go through `wait_with_timers`, which sleeps
on the dispatcher only until the thread's next timer is due and re-reads
the deadline when timers change. Guest callbacks of every kind (window
procedures, `TIMERPROC`s, `EnumWindows` callbacks) now share one
`call_guest`, with the same nesting, exit propagation and trace parenting.

Z-order follows Windows' creation rules: a new child goes to the bottom of
its siblings, so children are in creation order, first on top. The same
order drives hit-testing, `GetWindow`, `EnumChildWindows` and, later, a
dialog's tab order. A new top-level window goes on top.


## Dialog boxes (implemented, TQ45)

A dialog is an ordinary window of the system class `#32770` (atom
`0x8002`, registered with the process's window system when it starts), so
everything that works on a window works on one. Its window procedure is
Tequila's own: the class's `wndproc` is a sentinel address that
`call_proc` recognizes and answers natively (`dialog.rs`), which also keeps
`CallWindowProc` and `GetWindowLongPtr(GWLP_WNDPROC)` honest. The program's
`DLGPROC` lives in the dialog's extra bytes at the offsets Windows
documents (`DWLP_MSGRESULT` 0, `DWLP_DLGPROC` 8, `DWLP_USER` 16), so the
usual `SetWindowLongPtr(hDlg, DWLP_USER, ...)` idiom works untouched.

Every message goes to the `DLGPROC` first. If it returns zero the message
gets `DefDlgProc`'s handling; if it returns nonzero the answer is
`DWLP_MSGRESULT`, except for the handful of messages (`WM_INITDIALOG`,
`WM_CTLCOLOR*`, `WM_QUERYDRAGICON`, ...) whose answer is the return value
itself.

Templates, `DLGTEMPLATE` and `DLGTEMPLATEEX` alike, are parsed completely
before anything is created (`parse`), so a malformed one leaves no windows
behind. A template's controls are created as children of the dialog, in
template order, through the same `create_window_with` that
`CreateWindowEx` uses; the predefined class atoms (`0x80` `BUTTON` ...
`0x85` `COMBOBOX`) become their names. A template naming a class that does
not exist fails (`ERROR_CANNOT_FIND_WND_CLASS`) unless it has
`DS_NOFAILCREATE`; a program can also use classes of its own.

Geometry: dialog units convert at Tequila's fixed base units of 8 by 16
(`GetDialogBaseUnits`); the template's rectangle is the *client* area, so
the window is that plus the non-client insets its style needs, placed
relative to its owner's client area (or centered with `DS_CENTER`).

A non-child window made with a parent is *owned* by it, not its child
(`Window::owner`): `GetParent` and `GetWindow(GW_OWNER)` name the owner,
destroying the owner destroys what it owns first, and the window remains a
top-level window with a surface of its own. `EnableWindow` and
`WS_DISABLED` exist: a disabled window (or one under a disabled window)
gets no keyboard or mouse messages, loses the focus and capture when it
is disabled, and is told with `WM_ENABLE`.

`DialogBoxParam` disables the owner, creates the dialog, sends
`WM_INITDIALOG` (its `wParam` the first tab stop, its `lParam` the
program's; a nonzero answer gives that control the focus), then runs its
own loop, the same wait as `GetMessage`'s (`wait_message_for`), until
`EndDialog`, the dialog's destruction or `WM_QUIT`. Each message goes
through `IsDialogMessage` and then the usual translate and dispatch. A
`WM_QUIT` is put back for the program's own loop. Afterwards the owner is
enabled and activated and the dialog destroyed. `CreateDialogParam` does
the creation only.

`IsDialogMessage` handles Tab (and Shift+Tab), Enter (the `DM_SETDEFID`
button, else `IDOK`) and Escape (`IDCANCEL`), unless the control with the
focus keeps the key by answering `WM_GETDLGCODE`. `DefDlgProc` turns
`WM_CLOSE` into `WM_COMMAND(IDCANCEL)` and restores the focus to the
control that had it when the dialog is activated.

`tests/pe/entry_dialog.c` checks all of this from a MinGW-built guest;
`dialog.rs` unit-tests the parser.

## Standard controls (implemented, TQ46)

`STATIC`, `BUTTON` and `EDIT` are system classes (atoms `0x8004`, `0x8003`
and `0x8001`), registered when the process starts and made the way the
dialog class is: each class's window procedure is a sentinel address that
`call_proc` answers natively (`controls.rs`), so a control is otherwise an
ordinary child window. Its text is the window's text, so `GetWindowText`,
`SetWindowText` and `WM_SETTEXT` work on it and ANSI and Unicode callers
are converted as for any window (`EM_REPLACESEL` is converted too). A
system class takes the encoding of the function that made the window,
`CreateWindowExA` or `W`, and `IsWindowUnicode` says which. What a control
remembers besides that (a button's check state, an edit control's
selection) is kept by window handle in `ProcessState::controls` and
dropped when the window is destroyed.

Controls tell their parent what happened with `WM_COMMAND`, as Windows
does: the notification code in the high word of `wParam`, the control's id
in the low word, the control's handle in `lParam`. It goes to the parent as
a sent message.

`STATIC` draws left, centered and right text (word wrapped, `&` marking a
mnemonic that is hidden but not underlined, unless `SS_NOPREFIX`) and the
rectangle and frame styles. `BUTTON` is a push button, default push
button, check box, three-state box, radio button (automatic ones uncheck
the others in their `WS_GROUP` run) or group box. The mouse presses a
button and takes the focus and capture, and releasing it over the button
clicks; moving off and back on lets go and presses again; the space bar
clicks too. `BM_CLICK` does the same without the mouse and does nothing to
a disabled button. `CheckDlgButton`, `IsDlgButtonChecked` and
`CheckRadioButton` are `BM_SETCHECK` and `BM_GETCHECK` on the control.
`EDIT` is single-line: typing, backspace, delete, the arrow, home and end
keys, a selection (shift with the arrows, dragging, `EM_SETSEL`, Ctrl+A),
a caret drawn while it has the focus, a length limit, `ES_NUMBER`,
`ES_UPPERCASE`, `ES_LOWERCASE`, `ES_READONLY`, `ES_PASSWORD` (or
`EM_SETPASSWORDCHAR`), scrolling to keep the caret in view, and
`EN_UPDATE` then `EN_CHANGE` after every change and `EN_SETFOCUS` and
`EN_KILLFOCUS`.

Controls draw with `paint_native`: a `Canvas` over the window's client
area, clipped to what needs painting, that can also reach the window's
own border (`WS_BORDER`, `WS_EX_CLIENTEDGE`), which an edit control draws
for itself since Tequila has no non-client painting of its own.

The dialog code uses them: a dialog's default push button is the first
`BS_DEFPUSHBUTTON` in its template, `DM_SETDEFID` changes which control is
drawn as the default, Enter presses the focused push button (else the
default one), and moving the focus to a control that has a selection, an
edit control, selects all its text.

`tests/pe/entry_controls.c` checks all of this from a MinGW-built guest and
leaves its window showing; `tests/pe/entry_controls.rc` is a dialog of
real controls, and the runtime test checks pixels of what was left.

### Mouse pass-through and the form exhibit (TQ47)

Hit-testing skips a window that is `hit_transparent` (`HTTRANSPARENT`) and
looks at the ones beneath it. The controls set it: a group box always, a
static control unless it has `SS_NOTIFY` (`BM_SETSTYLE` re-evaluates it).
Without this, a group box, created before the controls it surrounds and so
above them in Z-order, would swallow their clicks. Tequila does not send
`WM_NCHITTEST`, so a program's own window cannot answer `HTTRANSPARENT`.

`tests/pe/entry_gui_form.c` is the exhibit: a registration form (a dialog of
real controls run with `DialogBoxParam`), then a window showing what was
entered. Its test fills the form in through the headless display as a
person would, with the keyboard and mouse events that reach the controls
through the ordinary input path, and checks what the program read back.
`tequila run --display linux tests/pe/entry_gui_form.exe` shows it on the
desktop.

## Scroll bars and list boxes (implemented, TQ48)

`SCROLLBAR` and `LISTBOX` are system classes made like the other controls
(atoms `0x8006` and `0x8005`).

A scroll bar (`scrollbar.rs`) has a range, a page and a position, with
Windows' rule that the largest position is `max - page + 1`. Its geometry
(two arrow buttons, a track, a thumb sized by the page) is pure arithmetic,
unit-tested, and shared with the list box's own bar. As in Windows, a scroll
bar does not move itself when the user clicks it: the arrows, the track and
the keyboard tell the parent (`WM_HSCROLL` or `WM_VSCROLL`, by the bar's
orientation, with `SB_LINEUP` and its relatives in the low word of `wParam`
and the position in the high word for the thumb), and the program answers
with `SetScrollInfo`. Only dragging the thumb moves it, and only for the
drawing: `SB_THUMBTRACK` as it goes, `SB_THUMBPOSITION` then `SB_ENDSCROLL`
on release, after which the thumb is back at the position the program last
set. `SetScrollInfo`, `GetScrollInfo`, `SetScrollPos`, `GetScrollPos`,
`SetScrollRange` and `GetScrollRange` work on a control (`SB_CTL`) and on an
ordinary window's `SB_HORZ` and `SB_VERT`, which are drawn (see "Scroll bars
of ordinary windows", below).

A list box (`listbox.rs`) is a `List` (items, selection, caret, first item
shown), whose rules are plain methods, unit-tested: sorted insertion,
case-insensitive prefix and exact search that wraps, inserting and deleting
with the selection following its item, and scrolling that keeps an index in
view and the last page full. The control draws it and takes the mouse
(a click selects, dragging follows the mouse, the wheel scrolls three lines
a notch), the keyboard (arrows, Home, End, Page Up and Down, the space bar
in a multiple-selection list, typing a letter) and the `LB_*` messages,
for single, multiple (`LBS_MULTIPLESEL`) and extended (`LBS_EXTENDEDSEL`:
shift extends from an anchor, control adds) selection. A list with
`LBS_NOTIFY` tells its parent `LBN_SELCHANGE`, `LBN_DBLCLK` (from
`WM_LBUTTONDBLCLK`) and `LBN_SETFOCUS`/`LBN_KILLFOCUS`, and only when the
selection really changes. A list with `WS_VSCROLL` has the scroll bar of its
window, shown while there is more than fits (see below).

A message that carries a string (`LB_ADDSTRING`, `LB_INSERTSTRING`, the
find and select messages) is converted between ANSI and Unicode callers
like `WM_SETTEXT`; `LB_GETTEXT`, whose buffer's size is not told, asks the
list how long the item is and converts what it writes.

`tests/pe/entry_lists.c` checks all of this from a MinGW-built guest and
leaves its window showing, with pixel checks in the runtime test. The form
exhibit now has a list box too, chosen from with a real mouse click through
the display.

## Combo boxes (implemented, TQ49)

`COMBOBOX` (atom `0x8007`) is built as Windows builds it, from controls that
already exist (`combobox.rs`): an `EDIT` child (identifier `0x3E9`) for
`CBS_SIMPLE` and `CBS_DROPDOWN`, and a `LISTBOX` (`0x3E8`) that holds the
items. For `CBS_SIMPLE` the list is a child under the edit control, always
showing. For the other two it is a pop-up window the combo box owns
(`Window::owner`), created hidden, with a host surface of its own like any
top-level window, and shown under the combo box, in screen coordinates,
when it drops down. So the combo box's `CB_*` messages are the list's `LB_*`
ones, its edit control is an ordinary edit control, and what they tell it
(`EN_*`, `LBN_*`) it turns into `CBN_*` for its own parent.

A control that has an owner but no parent (the pop-up list) sends its
`WM_COMMAND` notifications to its owner, which is what `GetParent` answers
for it too. A window inside a control (the edit control) counts as the
control when a dialog tabs from it, so Tab from an editable combo box goes
on to the next control of the dialog rather than starting again.

A dropped-down list has the mouse: the combo box gives it the capture, so
mouse events from the pop-up's own surface, and a click anywhere else,
reach it. It highlights what the mouse is over without saying so, tells its
combo box when the button comes up over an item (which chooses it) or goes
down outside (which cancels), and keeps the capture when the button comes
up for anything else, such as its scroll bar. The combo box takes the
keyboard, on its edit control's behalf too: Up, Down, Page Up and Down move
the list (the highlight when it is dropped, the choice when it is not),
F4 drops or closes it, Enter chooses and Escape cancels, and while it is
dropped it asks for every key (`DLGC_WANTALLKEYS`) so a dialog does not take
Enter for its default button.

For the two drop-down styles the window is only as tall as its box (20
pixels); the height `CreateWindow` or a dialog template gave is what the
list may take when it drops (`CB_GETDROPPEDCONTROLRECT`).

`tests/pe/entry_combos.c` checks all of this from a MinGW-built guest, with
pixel checks in the runtime test. The form exhibit has a billing drop-down,
which its test drops by clicking through the display and then chooses from
by clicking on the pop-up's own surface.

## Message boxes (implemented, TQ50)

`MessageBoxA`, `MessageBoxW`, `MessageBoxExA` and `MessageBoxExW`
(`msgbox.rs`) make a dialog the way a program would: a dialog template is
built on the fly (an icon, a text, and the buttons the type asks for, as
`STATIC` and `BUTTON` controls) and run by the dialog code, modally, with the
owner disabled meanwhile. So a message box is an ordinary top-level `#32770`
window with real controls in it, which a program can find (`FindWindow`),
inspect (`GetDlgItem`, `GetWindowText`) and press (`BM_CLICK`), and which a
timer in the program's own message loop can act on while it is up.

Its dialog procedure is Tequila's own: a sentinel address that `dialog::proc`
recognizes, like the native window procedures of the controls. It gives the
default button the focus when the box opens (so Enter, which
`IsDialogMessage` turns into a press of the focused push button, presses it)
and ends the dialog with the id of the button pressed. The close box and
Escape mean `IDCANCEL`: a box with a Cancel button ends with it, one that has
only OK ends with `IDOK`, and the others (yes/no, abort/retry/ignore) ignore
them, as Windows' do.

A box made with `MB_TASKMODAL` and no owner disables all the enabled
top-level windows of its thread while it is up, so the whole program waits
(the ones it disabled are enabled again after, and only those).

A button's ids are `IDOK` 1, `IDCANCEL` 2, `IDABORT` 3, `IDRETRY` 4,
`IDIGNORE` 5, `IDYES` 6, `IDNO` 7, `IDTRYAGAIN` 10 and `IDCONTINUE` 11;
`MB_DEFBUTTON1` to `4` choose which is the default. The text is a
`STATIC` with `SS_NOPREFIX`, so `&` is shown as it is, and the icon a
`STATIC` with `SS_ICON` whose picture the new `STM_SETICON` sets: the system
icons are drawn as Tequila's own shapes. A template's `ICON` statements
naming a system icon work the same way now.

The layout is pure arithmetic (`layout`, unit-tested): the text wraps at 44
columns, the box is as wide as its icon and text or its buttons need,
centered on the screen, buttons 76 by 24 pixels.

`tests/pe/entry_msgbox.c` shows every button set and default, the icons, a
box without a caption, the close box and Escape, Enter, wrapping, Unicode
and an invalid owner from a MinGW-built guest.

## Menus on dialogs, and the dialog keyboard (implemented, TQ51)

A dialog template's `MENU` was already loaded when a dialog was created
(`menu_resource`), and a menu bar is a property of any window that is not a
child, so a dialog with a menu has the same bar as any window: drawn on its
surface, above the client area (the template's rectangle is the client area,
so the window is that much taller), used with the mouse and keyboard, changed
with `SetMenu`/`GetMenu`/`DrawMenuBar`, and answered with `WM_COMMAND` to the
dialog procedure, modal or not. Nothing about that needed to change.

`IsDialogMessage` gained the keys a real dialog is used with:

- **Arrow keys** go round the group the control is in (a run of controls
  starting at one with `WS_GROUP`), wrapping, skipping any that is hidden or
  disabled. Landing on a radio button chooses it (a `BM_CLICK`, so its
  parent is told too); landing on anything else only moves the focus. A
  control that asks for the arrows in `WM_GETDLGCODE` (an edit control, a
  list, a drop-down list combo box, a scroll bar) keeps them.
- **Mnemonics**: `WM_SYSCHAR`, which is Alt with a letter, goes to the first
  button or label after the control with the focus (wrapping) whose text has
  `&` before that letter. A button takes the focus and is pressed (a check
  box toggles, a radio button is chosen); a label or group box passes the
  focus to the next control that can be tabbed to. If nothing has it, the
  message is left for the window's default handling.
- **Radio buttons and Tab**: the radio button that is chosen is the one Tab
  stops at in its group, so choosing one (a click, an arrow, `BM_SETCHECK`)
  gives it `WS_TABSTOP` and takes it from the others.

Alt with a letter belongs to the dialog's controls before the menu when a
control of the dialog has it as its mnemonic (`dialog::wants_mnemonic`,
asked by the menu code before it takes the key), as in Windows, where the
dialog's `IsDialogMessage` sees it first. And Alt with a letter no item of a
menu bar has as its mnemonic no longer belongs to the menu: it is not swallowed, the bar is not opened, and the key
goes on as an ordinary `WM_SYSKEYDOWN` and `WM_SYSCHAR`, so a dialog's
mnemonics work in a dialog that has a menu. The window is still sent
`WM_MENUCHAR`, as before.

`tests/pe/entry_dialog_keys.c` checks the menu and the keys from a
MinGW-built guest. Run with `host` on its command line, its modal dialog
waits for the display, and the runtime test drives it as a person would:
Alt+G to press a button, a click on a radio button, the Down arrow, Alt+L,
and File then Exit with the mouse, and the guest checks the exact commands
the dialog received.

## Scroll bars of ordinary windows (implemented, TQ52)

`WS_VSCROLL` and `WS_HSCROLL` are part of a window's non-client geometry: a
vertical bar takes 16 pixels from the right of the client area, a horizontal
one 16 from the bottom (`metrics::insets`), so `GetClientRect`,
`AdjustWindowRect` and everything derived from a client size account for
them. Nothing draws a bar into the window's own bitmap. Like the menu bar it
is drawn onto the frame as it is presented (`winbars::compose`), from the
range, page and position the program last set (`ControlState::bars`, which
any window has), for the top-level window and every visible window under it,
so the program's painting never has to know about them. A top-level window's
surface is its client area plus its bars plus its menu bar, and the surface
sizes (creation, resizing, the host's `Resized` events) all account for it.

The mouse is handled before the program sees it (`winbars::route`, called
from the input routing): a press on an arrow, the track or the thumb, and
everything up to the button coming up, is turned into `WM_HSCROLL` and
`WM_VSCROLL` messages for the window, and the mouse messages never reach the
program. The bar does not move by itself: the program answers with
`SetScrollInfo`. A dragged thumb follows the mouse, for the drawing, until it
is let go. Which bar and what is held is remembered in `ControlState`
(`nc_drag`, `nc_held`) and `ProcessState::nc_scroll`.

Showing and hiding: a bar is shown while its style bit is set.
`SetScrollInfo` and `SetScrollRange` set and clear the bit as Windows does (a
bar with nothing to scroll is hidden unless `SIF_DISABLENOSCROLL`, and one
that has something is shown, even on a window made without), and
`ShowScrollBar` does so directly. Because the client area changes, the
window's surface follows, everything is painted again, and the window gets
`WM_SIZE` (`winbars::client_changed`).

The list box uses the same bars rather than drawing its own: it keeps its
window's range, page and position in step with its items after every message
(`sync_bar`), so the bar shows exactly while there is more than fits, and it
answers `WM_VSCROLL` (line, page, thumb, top, bottom). A combo box's
drop-down list is the same list, so it has them too, and the mouse works on
its bar while it is down. A combo box removes `WS_VSCROLL` from itself,
since in Windows the style is for its list.

`tests/pe/entry_winbars.c` checks the geometry, the showing and hiding, the
`WM_SIZE`s, `ShowScrollBar`, the errors and a child's bars from a MinGW-built
guest. Run with `host` on its command line it scrolls as programs do and the
runtime test uses its bars with the mouse: an arrow, the track, a dragged
thumb, on both bars, checking the positions the program reports and the
pixels of what is left.

## The Linux display on a high-resolution desktop (implemented, TQ53)

The program's pixels are *logical* pixels: a window it makes 240 by 260 is 240
by 260 of them, whatever the screen. On a 3840 by 2400 laptop panel with the
desktop scaled 2x that was a window a quarter of the size anyone expects, so
the Linux display (`tequila-display-linux`) now scales, and only it does:
nothing above the `DisplayHost` trait sees a scale, and the headless display
has none.

Each surface has a whole-number scale, the desktop's scale factor for its
monitor rounded (a factor of 1.5 gives 2, 1.25 gives 1), or the value of the
environment variable `TEQUILA_SCALE` (1 to 16) if that is set. Its window is
that many times the surface's size; a presented frame is shown with each pixel
as a square of that many (nearest neighbor, so text stays crisp); and
everything crossing the crate is converted in both directions: the size and
position asked for, the sizes and positions the desktop reports (the user
resizing or moving the window), the pointer's position, and the screen's size
(`screen_size` is in logical pixels, so the program sees the 1920 by 1200 a
2x display is worth). When a window moves to a monitor of another scale
(`ScaleFactorChanged`) it keeps its logical size and is shown at the new scale.

The arithmetic (`scale_for`, `physical`, `logical`, `scale_into`) is pure and
unit-tested without a display.

## The milestone program (implemented, TQ56)

`lab/corpus/tqdraw` is a drawing program built with MinGW, run under Tequila
on the headless display and driven like a person drives it. To run it the GDI
gained memory DCs with compatible bitmaps, `BitBlt` and `PatBlt` with the
raster operations (`tequila_gdi::Rop`), and `Ellipse`; menus gained
`CheckMenuRadioItem`; and kernel32's string functions and `wsprintf` (a pure,
unit-tested formatter) were added. The behaviors are in
`behaviors/paint.rs` and `behaviors/strings.rs`; the ledger says what each
rests on.

## A program nobody wrote for Tequila (implemented, TQ57)

Wine's Minesweeper runs. Every guest thread now has a thread environment
block and PEB (`gs` is pointed at it with `arch_prctl`, per host thread), a
native C runtime answers `ucrtbase.dll` and `msvcrt.dll` (`behaviors/crt.rs`),
delay-load imports are bound with the ordinary ones (`tequila-pe`), and
bitmap resources are decoded (`tequila_gdi::Bitmap::from_dib`).

## Structured exception handling (implemented, TQ61)

`tequila-unwind` undoes a frame from its `UNWIND_INFO` and is pure. The
natives are in `behaviors/seh.rs`: `RtlLookupFunctionEntry`,
`RtlVirtualUnwind`, `RtlCaptureContext`, `RtlRestoreContext`, `RtlUnwindEx`,
`RaiseException`, `__C_specific_handler`, vectored handlers and the
unhandled-exception filter. Two pieces of machinery sit under them: the import
dispatcher can continue the guest from a `CONTEXT` instead of returning (so an
unwind is a jump that abandons the frames below it, and `tequila-abi` drops the
calls it abandoned), and `HostFaults` (`tequila-host`, `tequila-host-linux`)
turns a signal in guest code into a `FaultFrame` on the guest stack and a call
to an entry the runtime supplied.

## LoadLibrary of a DLL nothing imports (implemented, TQ68)

The static loader (`entry.rs`) maps everything an image imports, transitively,
once, before the entry point ever runs; every behavior that answers
`LoadLibrary`, `GetModuleHandle` and `GetProcAddress` (TQ59) only ever
searched what that walk had already found. A plugin-style DLL a program
discovers and loads by name at run time, that nothing's import table ever
names, could not be loaded at all. `behaviors/library.rs`'s `load_dynamic`
closes that gap: asked for a name that is neither an already-known module nor
a system DLL, it asks the same `ModuleProvider` the static loader itself used
(now kept on `ProcessState`, alongside the owning dynamic mappings and
their reference/dependency records; TQ84 releases unreachable mappings
after detach callbacks), maps it and, recursively, everything it
depends on, binds every new import (an application module's export, followed
through forwarders, or a Windows system symbol reached through the very stub
table `GetProcAddress` already hands out addresses from), and calls each new
module's `DllMain(DLL_PROCESS_ATTACH)` in dependency order. TQ81 publishes
the batch to `ProcessState::modules` before these callbacks, so every other
behavior finds it during initialization as well as after it.

Two rules keep it correct. First, `DllMain` is called reentrantly, on the
calling guest thread's own stack, through `tequila_abi::call`'s zero
stack-top ("stay put") rather than `call_on_stack`'s fresh one: this handler
is itself already running as a nested import call on that stack (the same
`window.rs`/`call_guest` pattern a `SendMessage` call already uses to call
back into a `WndProc`), and resetting `rsp` to a "fresh" stack that is
already in use would stomp the live frame underneath it. Second, `lpvReserved`
is NULL for every call this loader makes, attach and detach alike — Windows'
own documented difference between a `LoadLibrary` load and one reached
through an import table or process start, which is why `entry.rs` passes a
non-null placeholder for that case and this does not.

A `DllMain` returning `FALSE`, or asking to exit the process, unwinds or
propagates exactly as the static loader's own attach loop does, and an import
this run-time load cannot resolve fails the whole call — a narrower
guarantee than the static loader's "runs as far as what it calls exists",
recorded as a simplification in `docs/BEHAVIOR_LEDGER.md` rather than left
implicit. TQ83 below attaches TLS for dynamically loaded modules.

`tests/pe/dll/app_dynamic.exe` is the exhibit: its own import table names no
DLL, and it loads `libplug.dll`, resolves and calls an export, and checks
that its `DllMain` saw a NULL `lpvReserved`, entirely through
`LoadLibraryA`/`GetProcAddress` at run time.

## Critical sections (implemented, TQ69)

Found while scoping C++ exceptions as the next piece of work: a normally
linked (not freestanding) MinGW `g++` program, the first to reach this far,
ran all the way through PE loading, CRT startup and global C++ static
initializers — further than any prior test — before stopping on
`InitializeCriticalSection`, which nothing implemented. The MinGW C runtime
uses critical sections for its own internal locking (`malloc`, locale data)
whatever language a program is written in, which is exactly why every prior
fixture (hand-rolled, freestanding, no CRT) never exercised this.

A critical section is Windows' unnamed, process-local, recursive lock: no
`HANDLE`, identified only by the guest address of the `CRITICAL_SECTION`
structure the guest allocated for itself. `behaviors/critsec.rs` keeps
nothing of that structure's own layout (`DebugInfo`/`LockCount`/
`RecursionCount`/`OwningThread`/`LockSemaphore`/`SpinCount`); the address is
only ever a key into `ProcessState::critical_sections`, created the first
time any of the five functions names it.

The lock itself is an ordinary `tequila_objects::KernelMutex` — the same
recursive, thread-owned lock behind a kernel `Mutex` object
(`behaviors/sync.rs`) — so `EnterCriticalSection` is that mutex's own wait,
through the one dispatcher every wait in this codebase already shares, and
is woken by it exactly like any other wait when the process shuts down.
`TryEnterCriticalSection` polls and acquires under the dispatcher's lock
without blocking; `LeaveCriticalSection` releases one level of ownership.
Reusing `KernelMutex` brings one simplification along with it, recorded in
`docs/BEHAVIOR_LEDGER.md`: a thread that exits while still holding a
critical section releases it (as an abandoned mutex would) rather than
leaving every other waiter deadlocked forever, which is what real Windows
does for that specific misuse.

`tests/pe/entry_critsec.c` checks recursive ownership by the same thread (a
second, non-blocking entry succeeds; the lock is still held after only one
of the two leaves), that a second real thread's `TryEnterCriticalSection`
correctly sees it held and later free, and a genuinely contended
`EnterCriticalSection` that blocks a second thread until the owner leaves and
then wakes it — proving the dispatcher integration actually blocks and wakes
rather than busy-spinning or racing.

## `_onexit`, `_cexit` and `signal` (implemented)

Found immediately after critical sections, still scoping C++ exceptions: a
normally linked (not freestanding) MinGW `g++` program's `mainCRTStartup`
calls `_cexit()` after `main` returns and before it calls `ExitProcess`
itself, to run whatever `_onexit` registered — a different, later place than
this project's own `exit`/`_exit` behaviors (TQ57) ever needed to look.

`_onexit(function)` always succeeds, appending to
`Crt::onexit`; `_cexit`/`_c_exit` and `exit` both run that chain, last
registered first, through `run_atexit_chain` (`behaviors/crt.rs`), reentrantly
on the guest's own stack via the same `call_guest` `window.rs` already uses
for a window procedure — draining the list makes running it from both
`_cexit` and `exit` for one program safe, since the second call finds nothing
left to run. `_exit` and `quick_exit` deliberately do not run it, matching
their own documented difference from `exit`.

`signal` is accepted and its handler remembered per signal number, so a
later call reports back what an earlier one set, but it is never actually
invoked: nothing delivers a C signal to guest code (a hardware fault or
`RaiseException` becomes a Windows exception instead, `behaviors/seh.rs`).

`tests/pe/entry_crt_exit.c` checks `_onexit`'s reverse-of-registration order
through `_cexit`, that a second `_cexit` runs nothing more, and `signal`'s
previous-handler return value without ever calling the handler back.

## Imported data symbols: `__initenv`, `_fmode`, `_commode` (implemented, TQ71)

Still bringing up a normally linked MinGW C++ program's CRT startup: the
next thing it did was crash with a genuine access violation writing through
`__initenv`. Every import Tequila had ever bound, in the whole codebase
until now, was a callable function, resolved to a generated stub; disassembly
showed `mainCRTStartup` instead reading an IAT slot's own *content* as a
pointer and writing through it — `__initenv` is a plain variable
`msvcrt.dll` exports, not a function, and the stub address sitting in that
slot was exactly the wrong kind of value to dereference as data. Confirmed
against this project's own MinGW toolchain (`nm` on its import library:
`__initenv`, `_fmode` and `_commode` are `I`, imported data, while `_errno`,
similarly named, is `T`, a real function) rather than assumed from naming
alone.

`Registry::Binding` (`registry.rs`) is now `behavior`, `evidence`, and a
`BindingKind` of either `Function` (an arity and an adapter, as every binding
was before) or `Data` (one address, valid for the life of the process).
`Registry::register_data` binds the second kind; `imports.rs`'s three
binding passes branch on it, and a data import's IAT slot is patched with
that address directly — no stub, no executable memory generated for it at
all. The one table `GetProcAddress` and a dynamically-loaded module's own
import binding (`behaviors/library.rs`, TQ68) already shared for every
system function's stub address now carries data addresses alongside them,
so both find either kind exactly the same way.

`behaviors/crt.rs` allocates one cell each for `__initenv`, `_fmode` and
`_commode` on the process heap when the registry is built, and binds them as
data. `_fmode` and `_commode` start at Windows' own documented defaults
(`_O_TEXT`, `0x4000`, and "do not commit", `0`); `__initenv` starts at zero,
since `mainCRTStartup` overwrites it itself before anything reads it.

Open / not implemented: a data import nothing has registered still gets the
existing function-shaped "unresolved" stub, which a program dereferencing it
as data (rather than calling it) will crash against oddly, not with a clean
diagnostic — nothing has demonstrated a need to generalize that yet.

`tests/pe/entry_crt_data.c` reads and writes `__initenv`, `_fmode` and
`_commode` directly (`__declspec(dllimport)`, so the compiler emits the
indirection itself; a plain `extern` would need runtime pseudo-relocation
support this freestanding build has no room for), checking their documented
starting values and that a write is visible on a later read.

## The classic `__iob_func` (implemented, TQ72)

Found immediately after data imports, still bringing up that same normally
linked MinGW C++ program: its own compiled CRT startup object calls
`__iob_func` internally, regardless of what a user's `#include <stdio.h>`
would macro-expand to on this toolchain (which prefers the newer
`__acrt_iob_func`, already implemented). `__iob_func` is the older,
pre-UCRT accessor, and it means something structurally different: instead
of one call per stream, it returns only the *base* of an array, and the
caller computes each stream's own address itself, as
`base + index * sizeof(FILE)` — using whatever `struct _iobuf` layout its
own compiled code was built against. Confirmed against this project's own
MinGW-w64 headers, with `_Static_assert(offsetof(FILE, ...))`/`sizeof`
compiled and checked directly rather than assumed: 48 bytes, 8-byte
aligned, on this non-`_UCRT`, `_WIN64` target.

`behaviors/crt.rs` gives `__iob_func` its own cell of that real size (three
slots), separate from `__acrt_iob_func`'s own Tequila-invented 16-byte
stride — the two are structurally incompatible, and a real program's
different compiled objects might reach either one, so both must work at
once, not be unified into one shared layout. `fwrite` now recognizes a
stream address computed against either base; `stdin` (index 0) is not a
writable target through either, matching the existing precedent for
`__acrt_iob_func`'s own base.

`tests/pe/entry_crt_iob.c` computes `stdout`/`stderr` from `__iob_func`'s
base exactly as compiled guest code does, and the CLI test checks the bytes
`fwrite` sends through them reach the real host stdout and stderr.

## More stream functions, the CRT's own locks, and `_errno` (implemented, TQ73)

Continuing to bring up the same normally linked MinGW C++ program, in the
order each was found: `fputc` and `fputs` (single characters and strings,
through the same stream identification `fwrite` already established, now
factored into `stdio_of`), `_lock`/`_unlock` (the C runtime's own internal
locks — malloc's, the locale's, and others whose exact purpose Tequila does
not need to know, only that entering and leaving with the same small
integer index, an undocumented MinGW-internal choice, synchronizes
correctly; each is an ordinary `KernelMutex`, recursive like a critical
section, through the one dispatcher every wait shares), `_errno` (a cell
per thread, allocated the first time each asks; nothing in this codebase
sets errno itself yet, so every cell starts, and stays, zero), and
`vfprintf` (formats with the same engine `_vsnprintf` uses, `strings::format`,
reading its arguments from a caller-built `va_list` in guest memory, then
writes the result to whichever standard stream `stdio_of` recognizes).

`fprintf` (the raw vararg form) was added in TQ76. The earlier
investigation exposed eager reads of unused stack arguments in `wsprintf`;
the checked variadic argument path described below resolves that risk.

`tests/pe/entry_crt_stream.c` exercises `fputc`, `fputs` and `vfprintf`
(through a small `va_list`-building wrapper) against both a real stream and
an unrecognized one, `_lock`/`_unlock` recursively (including two distinct
lock numbers, independent of each other), and `_errno`'s cell surviving a
second call.

## Checked variadic formatting arguments (TQ75)

`wsprintfA/W` now declares only its two fixed arguments, so import tracing
never reads nonexistent variadic stack slots. `ImportCall::variadic_u64`
reads register arguments directly and delegates stack reads to the host's
checked guest-memory reader, with checked address arithmetic. Formatting
fetches each argument only when the format requests it. An unreadable
requested argument returns zero with `ERROR_NOACCESS`; this is Tequila's
failure policy, not a Windows-verified contract. Existing format and output
limits remain unchanged.

`entry_format.c` exercises literal and escaped-percent formats, register
and stack arguments, and A/W calls with unused stack arguments behind an
inaccessible page, both with and without tracing. Its alternate stack has
1 MiB below the boundary because Rust import handlers run on it too.

## Direct `fprintf` (TQ76)

The checked variadic reader also serves `fprintf`, completing the direct
CRT call that was previously blocked by eager stack reads. Its import
arity is two, and it reuses `write_formatted` and `stdio_of`. The formatting
helper accepts fallible argument reads and finishes formatting before any
stream write, so unreadable arguments fail with a negative return and no
partial output. `vfprintf` uses the same path with checked address addition.
The existing format subset, argument cap, and standard-stream restriction
still apply. See the TQ76 ledger entry for evidence and remaining gaps.

## PEB startup parameters (TQ77)

The PEB now points to a process-owned `RTL_USER_PROCESS_PARAMETERS` prefix.
Its documented `ImagePathName` and `CommandLine` fields are counted UTF-16
strings, with byte lengths excluding the NUL and capacities including it.
All guest threads see the same parameters. The command buffer is shared
with `GetCommandLineW`; the image path comes independently from the new
`ProcessOptions::image_path` field, which defaults to empty for embeddings
that have no path. Since TQ78 the CLI translates the image path through
its mapped drives; the command-line text still uses the path as invoked.

The parameter prefix and image string live in the PEB's heap allocation;
reserved fields are zero. No loader list, current directory, environment
pointer, standard handles, or remaining internal process-parameter fields
are supplied yet. Strings whose terminated UTF-16 buffers cannot fit a
16-bit `MaximumLength` cause startup block creation to fail instead of
wrapping the descriptor. Guest mutation of descriptor pointers is not
synchronized back to process options or the command-line accessor.

`entry_parameters.c` compiles static layout assertions against MinGW's
`winternl.h`, reads the PEB through `gs`, and compares the command line to
`GetCommandLineW` on both the main thread and a worker. It emits raw UTF-16
so the CLI regression can independently compare an image path containing
spaces and a surrogate pair, plus quoted, Unicode, and empty arguments,
with tracing enabled and disabled. Before this change the fixture returned
39 at its null-parameters check. Unit coverage checks empty and maximum
representable string lengths as well as the overflow boundary.

## Guest-visible image paths (TQ78)

The CLI now derives `ProcessOptions::image_path` from its configured drive
mappings, so the PEB image filename can be reopened with `CreateFileW`.
With the default mapping, `/host/app/program.exe` becomes `C:\program.exe`.
Explicit mappings use the deepest containing directory; equal roots choose
the first drive letter. Both the image and drive roots are canonicalized
on the host, resolving relative paths and symlinks before comparison.

This is Tequila's namespace policy. It does not invent an extra drive when
explicit mappings leave the image outside the guest filesystem. An image
without a representable mapped name gets an empty `ImagePathName`; startup
still succeeds. Invalid roots are skipped. A candidate must round-trip
through the Windows path parser unchanged, so host filenames containing
Windows separators, reserved device names, or trailing dots cannot expose
a path to a different file. `GetCommandLineA/W` still returns the original
invocation text; image identity and argument text are independent.

The parameter fixture now opens a nonempty image path and reads its `MZ`
header. CLI coverage checks Unicode names, tracing, explicit and nested
mappings, drive-letter tie breaking, dot components, sibling directories,
invalid roots, and unrepresentable filenames. Embeddings supplying
`ProcessOptions` directly continue to choose their own image path.

## Module filename identity (TQ79)

`ModuleProvider::guest_path` optionally identifies a module in the guest
namespace. `DirectoryModules::with_guest_directory` supplies the CLI's
mapped directory while retaining the actual file's case. `Loaded` and
`ModuleInfo` carry this metadata unchanged through static and dynamic
loading. The executable's record receives `ProcessOptions::image_path`.
`GetModuleFileNameA/W` reads those records and applies the documented
terminated/truncated-buffer behavior; see TQ79 in the ledger for limits.

## The PEB loader list (TQ80)

`ProcessState` now keeps a small loader-list state alongside `modules`: the
address of a `PEB_LDR_DATA` once the PEB is built, and each module's
`LDR_DATA_TABLE_ENTRY` address, aligned by index with `modules`. `sync_ldr` maintains the links: it allocates an entry for each module
`modules` has grown by since the last call, then relinks all three
`LIST_ENTRY` module lists (`InLoadOrder`/`InMemoryOrder`/
`InInitializationOrder`) from scratch over the current, full set of entries.
Relinking the whole list on every change, rather than only the two
neighbors a real insert touches, is simpler and produces the identical
result; only a module already published keeps its own entry's address,
since a manual PEB walk elsewhere in the guest may already hold it.

`ProcessState::set_modules`, `append_modules` and `remove_modules` keep
the loader list aligned with module metadata: `set_modules` replaces the whole
module set (the static loader's initial publish, and the empty set at
process end) and folds in what used to be the `behaviors/mod.rs` `modules`
hook's own body (the executable's path, and extending hardware-fault
delivery ranges) so both paths keep the fault-range and loader-list logic in
one place; `append_modules` is `library.rs`'s existing dynamic-`LoadLibrary`
publish point, now before attach callbacks (TQ81). `remove_modules` removes
only a failed batch, retains the entries of surviving modules in their
original order, then relinks the lists and updates fault ranges. Successful
nested loads survive this removal. `peb()` builds the `PEB_LDR_DATA`
header itself (`Length`, `Initialized`, zero otherwise) right after
allocating the parameter block, points `PEB.Ldr` at it, and calls
`sync_ldr` once against whatever `modules` already holds — by then, for the
static loader, everything the process starts with.

`app_ldr.c` (`tests/pe/dll`) is the fixture: a hand-written struct for the
layout MinGW's `winternl.h` does not name, checked with `_Static_assert`
both against itself and, where the header does name a field, against it
directly; a bounded, back-link-checked circular walk of each list; and a
per-module cross-check against `GetModuleHandle`. It statically imports
`libbase.dll` and dynamically loads `libplug.dll` with `LoadLibraryA`
before walking, so the loader list it checks has all three modules the
static and dynamic loaders between them produce.


## Forwarded export lookup (TQ82)

`GetProcAddress` validates its module handle, releases the module-table
lock, then calls `resolve_dyn` with an empty batch to resolve against the
published modules. This shares named/ordinal export matching, forwarder
recursion, normalized target DLL names and the depth limit with import
binding. A guest target returns its mapped code address; a system target
returns the registered behavior stub (system ordinals remain unsupported).
A failed resolution returns NULL and sets 127. No guest code executes while
the module-table mutex is held.

Forwarder dependencies are already loaded by the static or dynamic
loader's dependency walk. Direct lookup does not map additional images or
run initialization callbacks. `app_lookup` calls forwarded functions and
compares their addresses with direct exports, and exercises missing targets
and cycles without binding those failing exports into its import table.


## Dynamic image TLS (TQ83)

ProcessState tracks live TEBs and stable arrays of image-TLS pointers. A
thread's array reserves 1088 module slots even when startup images have no
TLS; later loads fill new slots without moving an array guest code may be
reading. add_dynamic_tls holds the TLS-module lock while validating and
installing new templates on all live threads, then publishes the templates
for future threads. Thread creation and cleanup use the same lock order
(TLS modules, then live thread blocks). Failed installation clears newly
written pointers and frees its allocations before returning failure.

The dynamic loader publishes mapped module metadata first, attaches TLS,
and calls validated callbacks through the nested ABI entry point before
DllMain. MODULE.TLS.CALL/RETURN records dynamic attach and unwind calls.
Failed initialization removes TLS records and copies alongside module
metadata, preserving nested successful loads. The startup runner queries
the current TLS set for process detach; guest threads refresh the set for
thread detach. A subsequent run retires the previous main TEB before
replacing startup templates. Image-TLS indices are separate from TlsAlloc.


## Dynamic DLL lifetime (TQ84)

ProcessState owns a Lifetimes graph beside its dynamic mapped images.
Nodes record direct LoadLibrary references, import/forwarder dependency
bases, and initialization/unload status; a separate sequence records
completed initialization order. Newly published nodes are temporary roots
until initialization completes. Successful loads add a direct reference;
failed batches discard their records. Each FreeLibrary decrements the
module's direct references, marks everything reachable from retained or
initializing roots, and selects the remaining completed nodes for unload.
This releases an unreferenced cycle without pretending each internal edge
is an independent external reference.

Selected nodes are marked unloading before any callback runs, preventing
recursive retention or duplicate detach. All selected mappings, TLS and
lookup metadata stay alive until the callback pass is complete. Removal
then updates TLS arrays, loader-list links and fault ranges before dropping
the images. Removed loader entries and their counted strings are freed;
surviving entries retain their addresses. MODULE.REFERENCE records load/free
operations and the direct count (or pinned status); MODULE.UNLOAD records
released dynamic images.

LoaderGate tracks the owning host thread and nesting depth through a
mutex/condition variable. Other host threads wait; same-thread callbacks
can reenter. It protects dynamic load/unload, direct symbol and filename
lookup, and TLS thread callback snapshots/invocation. Individual state
mutexes are released before executing guest code. Guest start routines run
outside the gate. Startup modules and system behavior handles are pinned;
TQ85 adds process-termination and DllMain thread notifications.


## DLL lifecycle notifications (TQ85)

The startup loader's module_initialized hook and the dynamic loader both
append successfully initialized module bases to ProcessState's common
initialization sequence. Removal prunes that sequence; a fresh run clears
it. Static DLLs with no entry point still run TLS callbacks and enter the
sequence. notify snapshots that sequence, module metadata and TLS under the
loader gate, then calls TLS/DllMain in attach or reverse detach order on the
calling thread's private stack. DLL return values are ignored except for
process attach, and no state mutex remains locked while callbacks execute.

Guest threads call notify before their start routine and on clean return
or ExitThread. Shutdown stops them without thread detach. Once end_process
has joined all workers, a ShutdownNotifications guard permits final imports
on the runner thread only. Dynamic DLLs detach first; startup DLLs and the
executable's TLS follow. An abandoned worker prevents the final callback
pass, preserving mappings and avoiding acquisition of a gate it may hold.

Thread notification snapshots are protected from reentrant FreeLibrary by
a scoped per-thread flag; other threads serialize at LoaderGate. Final
callbacks can inspect module metadata and use cleanup behaviors, while
load/unload and thread creation are refused during shutdown. The import
shutdown exception is restored by Drop and does not alter the process's
chosen exit code or resume other guest threads.
