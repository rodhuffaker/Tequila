/*
 * Exercises dialog boxes through user32 (TQ45): DIALOG and DIALOGEX
 * resources and in-memory templates, dialog units, modeless and modal
 * dialogs (`DialogBoxParam` disabling its owner and running until
 * `EndDialog`, or `WM_QUIT`), what the DLGPROC's return value means,
 * `DWLP_USER`, `IsDialogMessage` (Tab, Enter, Escape, and a control that
 * wants all keys), `DM_SETDEFID`, `WM_NEXTDLGCTL`, `WM_CLOSE` becoming
 * IDCANCEL, `GetNextDlgTabItem`/`GetNextDlgGroupItem`, the `Get/SetDlgItem*`
 * calls and `EnableWindow`. Controls are a class of the program's own, since
 * the standard ones do not exist yet. Exits with 0 if every check held,
 * else 1 + the line of the first that did not.
 */
#include <stdint.h>

typedef void *HANDLE;
typedef void *HWND;
typedef unsigned DWORD;
typedef unsigned UINT;
typedef int BOOL;
typedef uint64_t WPARAM;
typedef int64_t LPARAM;
typedef int64_t LRESULT;
typedef int64_t INT_PTR;
typedef unsigned short ATOM;
typedef LRESULT(__stdcall *WNDPROC)(HWND, UINT, WPARAM, LPARAM);
typedef INT_PTR(__stdcall *DLGPROC)(HWND, UINT, WPARAM, LPARAM);

typedef struct {
    UINT cbSize, style;
    WNDPROC lpfnWndProc;
    int cbClsExtra, cbWndExtra;
    HANDLE hInstance, hIcon, hCursor, hbrBackground;
    const char *lpszMenuName, *lpszClassName;
    HANDLE hIconSm;
} WNDCLASSEXA;
typedef struct { int32_t left, top, right, bottom; } RECT;
typedef struct { int32_t x, y; } POINT;
typedef struct { HWND hwnd; UINT message; WPARAM wParam; LPARAM lParam; DWORD time; POINT pt; } MSG;

__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);

__declspec(dllimport) ATOM __stdcall RegisterClassExA(const WNDCLASSEXA *wc);
__declspec(dllimport) HWND __stdcall CreateWindowExA(DWORD ex, const char *cls, const char *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) BOOL __stdcall DestroyWindow(HWND hwnd);
__declspec(dllimport) BOOL __stdcall IsWindow(HWND hwnd);
__declspec(dllimport) BOOL __stdcall IsWindowVisible(HWND hwnd);
__declspec(dllimport) BOOL __stdcall IsWindowEnabled(HWND hwnd);
__declspec(dllimport) BOOL __stdcall EnableWindow(HWND hwnd, BOOL enable);
__declspec(dllimport) HWND __stdcall GetParent(HWND hwnd);
__declspec(dllimport) HWND __stdcall GetWindow(HWND hwnd, UINT cmd);
__declspec(dllimport) HWND __stdcall FindWindowA(const char *cls, const char *name);
__declspec(dllimport) int __stdcall GetClassNameA(HWND hwnd, char *buf, int max);
__declspec(dllimport) int __stdcall GetWindowTextA(HWND hwnd, char *buf, int max);
__declspec(dllimport) int __stdcall GetWindowTextW(HWND hwnd, unsigned short *buf, int max);
__declspec(dllimport) BOOL __stdcall GetClientRect(HWND hwnd, RECT *r);
__declspec(dllimport) BOOL __stdcall GetWindowRect(HWND hwnd, RECT *r);
__declspec(dllimport) int __stdcall GetSystemMetrics(int index);
__declspec(dllimport) int64_t __stdcall GetWindowLongPtrA(HWND hwnd, int index);
__declspec(dllimport) int64_t __stdcall SetWindowLongPtrA(HWND hwnd, int index, int64_t value);
__declspec(dllimport) HWND __stdcall GetFocus(void);
__declspec(dllimport) HWND __stdcall SetFocus(HWND hwnd);
__declspec(dllimport) HWND __stdcall GetActiveWindow(void);
__declspec(dllimport) LRESULT __stdcall SendMessageA(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) BOOL __stdcall PostMessageA(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) void __stdcall PostQuitMessage(int code);
__declspec(dllimport) BOOL __stdcall GetMessageA(MSG *msg, HWND hwnd, UINT min, UINT max);
__declspec(dllimport) BOOL __stdcall PeekMessageA(MSG *msg, HWND hwnd, UINT min, UINT max, UINT remove);

__declspec(dllimport) HWND __stdcall CreateDialogParamA(HANDLE inst, const char *name, HWND parent, DLGPROC proc, LPARAM param);
__declspec(dllimport) HWND __stdcall CreateDialogParamW(HANDLE inst, const unsigned short *name, HWND parent, DLGPROC proc, LPARAM param);
__declspec(dllimport) INT_PTR __stdcall DialogBoxParamA(HANDLE inst, const char *name, HWND parent, DLGPROC proc, LPARAM param);
__declspec(dllimport) BOOL __stdcall EndDialog(HWND dlg, INT_PTR result);
__declspec(dllimport) BOOL __stdcall IsDialogMessageA(HWND dlg, MSG *msg);
__declspec(dllimport) HWND __stdcall GetDlgItem(HWND dlg, int id);
__declspec(dllimport) int __stdcall GetDlgCtrlID(HWND hwnd);
__declspec(dllimport) HWND __stdcall GetNextDlgTabItem(HWND dlg, HWND ctl, BOOL previous);
__declspec(dllimport) HWND __stdcall GetNextDlgGroupItem(HWND dlg, HWND ctl, BOOL previous);
__declspec(dllimport) BOOL __stdcall SetDlgItemTextA(HWND dlg, int id, const char *text);
__declspec(dllimport) UINT __stdcall GetDlgItemTextA(HWND dlg, int id, char *buf, int max);
__declspec(dllimport) BOOL __stdcall SetDlgItemInt(HWND dlg, int id, UINT value, BOOL is_signed);
__declspec(dllimport) UINT __stdcall GetDlgItemInt(HWND dlg, int id, BOOL *translated, BOOL is_signed);
__declspec(dllimport) LRESULT __stdcall SendDlgItemMessageA(HWND dlg, int id, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) DWORD __stdcall GetDialogBaseUnits(void);
__declspec(dllimport) BOOL __stdcall MapDialogRect(HWND dlg, RECT *r);

#define WS_POPUP 0x80000000u
#define WM_ENABLE 0x000A
#define WM_CLOSE 0x0010
#define WM_QUERYDRAGICON 0x0037
#define WM_GETDLGCODE 0x0087
#define WM_NEXTDLGCTL 0x0028
#define WM_KEYDOWN 0x0100
#define WM_INITDIALOG 0x0110
#define WM_COMMAND 0x0111
#define WM_USER 0x0400
#define WM_APP 0x8000
#define WM_GETTEXTLENGTH 0x000E
#define DM_GETDEFID 0x0400
#define DM_SETDEFID 0x0401
#define DLGC_WANTALLKEYS 0x0004
#define VK_TAB 0x09
#define VK_RETURN 0x0D
#define VK_ESCAPE 0x1B
#define GW_OWNER 4
#define GWL_EXSTYLE (-20)
#define DWLP_MSGRESULT 0
#define DWLP_DLGPROC 8
#define DWLP_USER 16
#define PM_REMOVE 1
#define COLOR_WINDOW 5
#define ERROR_CANNOT_FIND_WND_CLASS 1407
#define ERROR_CONTROL_ID_NOT_FOUND 1421
#define ERROR_RESOURCE_NAME_NOT_FOUND 1814
#define TEMPLATE(n) ((const char *)(uintptr_t)(n))
#define TEMPLATEW(n) ((const unsigned short *)(uintptr_t)(n))

static DWORD first_failed = 0;
static void check(int ok, int line) {
    if (ok) return;
    if (!first_failed) first_failed = (DWORD)line + 1;
    char msg[] = "check line NNN failed\n";
    msg[11] = (char)('0' + line / 100 % 10);
    msg[12] = (char)('0' + line / 10 % 10);
    msg[13] = (char)('0' + line % 10);
    DWORD written;
    WriteFile(GetStdHandle((DWORD)-12), msg, sizeof msg - 1, &written, 0);
}
#define CHECK(c) check((c) ? 1 : 0, __LINE__)

/* What the dialog and its controls saw. */
static struct {
    HWND owner, dlg_seen, init_focus;
    LPARAM init_param;
    int init_count, owner_enabled_at_init;
    int cmd_count;
    UINT cmd_id;
    HWND cmd_from;
    int enable_count;
    WPARAM last_enable;
} g;

static INT_PTR __stdcall dlgproc(HWND h, UINT m, WPARAM w, LPARAM l) {
    switch (m) {
    case WM_INITDIALOG:
        g.dlg_seen = h;
        g.init_count++;
        g.init_focus = (HWND)(uintptr_t)w;
        g.init_param = l;
        g.owner_enabled_at_init = g.owner ? IsWindowEnabled(g.owner) : -1;
        if (l == 0x5151) PostMessageA(h, WM_APP, 0, 0); /* the modal one ends itself */
        if (l == 0x7777) PostQuitMessage(7);
        return 1; /* the focus goes to the first tab stop */
    case WM_COMMAND:
        g.cmd_count++;
        g.cmd_id = (UINT)(w & 0xFFFF);
        g.cmd_from = (HWND)(uintptr_t)l;
        return 0; /* not handled: the default is nothing */
    case WM_APP:
        EndDialog(h, 42);
        return 1;
    case WM_USER + 5: /* handled: the answer is DWL_MSGRESULT */
        return 1;
    case WM_QUERYDRAGICON: /* handled: the answer is the return value itself */
        return 0x1234;
    }
    return 0; /* not handled: DefDlgProc does what it does */
}

static LRESULT __stdcall ctl_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_GETDLGCODE) return GetDlgCtrlID(h) == 104 ? DLGC_WANTALLKEYS : 0;
    if (m == WM_ENABLE) { g.enable_count++; g.last_enable = w; }
    return DefWindowProcA(h, m, w, l);
}

static LRESULT __stdcall owner_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    return DefWindowProcA(h, m, w, l);
}

static BOOL key(HWND dlg, HWND target, WPARAM vk) {
    MSG msg = {target, WM_KEYDOWN, vk, 0, 0, {0, 0}};
    return IsDialogMessageA(dlg, &msg);
}

static int text_is(HWND h, const char *want) {
    char buf[64];
    int n = GetWindowTextA(h, buf, sizeof buf);
    int i = 0;
    while (want[i] && buf[i] == want[i]) i++;
    return want[i] == 0 && buf[i] == 0 && n == i;
}

unsigned entry(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = ctl_proc;
    wc.hbrBackground = (HANDLE)(COLOR_WINDOW + 1);
    wc.lpszClassName = "DlgCtl";
    CHECK(RegisterClassExA(&wc));
    wc.lpfnWndProc = owner_proc;
    wc.lpszClassName = "DlgOwner";
    CHECK(RegisterClassExA(&wc));

    /* An owner at (100, 100) with no frame: its client area starts there. */
    g.owner = CreateWindowExA(0, "DlgOwner", "Owner", WS_POPUP, 100, 100, 400, 300, 0, 0, 0, 0);
    CHECK(g.owner);

    /* ---- a modeless dialog from a DIALOG resource ---- */
    HWND dlg = CreateDialogParamA(0, TEMPLATE(300), g.owner, dlgproc, 0x1234);
    CHECK(dlg && g.init_count == 1 && g.dlg_seen == dlg);
    CHECK(g.init_param == 0x1234 && g.owner_enabled_at_init == 1); /* modeless: the owner is untouched */
    char buf[64];
    CHECK(GetClassNameA(dlg, buf, sizeof buf) == 6 && buf[0] == '#' && buf[5] == '0');
    CHECK(text_is(dlg, "Test"));
    CHECK(GetParent(dlg) == g.owner && GetWindow(dlg, GW_OWNER) == g.owner);
    CHECK(!IsWindowVisible(dlg)); /* the template did not say WS_VISIBLE */
    RECT r;
    CHECK(GetClientRect(dlg, &r) && r.right - r.left == 200 && r.bottom - r.top == 120);
    /* The frame adds 3 on each side and a 23-pixel caption; the client
       area sits at the owner's origin plus the template's position. */
    CHECK(GetWindowRect(dlg, &r) && r.left == 117 && r.top == 94 && r.right == 323 && r.bottom == 243);

    HWND c1 = GetDlgItem(dlg, 1), c2 = GetDlgItem(dlg, 2);
    HWND a = GetDlgItem(dlg, 101), b = GetDlgItem(dlg, 102);
    HWND gam = GetDlgItem(dlg, 103), d = GetDlgItem(dlg, 104);
    CHECK(c1 && c2 && a && b && gam && d);
    CHECK(text_is(a, "Alpha") && GetParent(a) == dlg);
    CHECK(GetWindowRect(a, &r) && r.left == 130 && r.top == 130 && r.right - r.left == 80 && r.bottom - r.top == 20);

    /* WM_INITDIALOG's wParam was the first tab stop, and TRUE gave it the focus. */
    CHECK(g.init_focus == a && GetFocus() == a);
    CHECK(GetWindowLongPtrA(dlg, DWLP_DLGPROC) == (int64_t)(uintptr_t)dlgproc);
    SetWindowLongPtrA(dlg, DWLP_USER, 55);
    CHECK(GetWindowLongPtrA(dlg, DWLP_USER) == 55);

    /* Return values: handled means DWL_MSGRESULT, except where it means the value. */
    SetWindowLongPtrA(dlg, DWLP_MSGRESULT, 999);
    CHECK(SendMessageA(dlg, WM_USER + 5, 0, 0) == 999);
    CHECK(SendMessageA(dlg, WM_QUERYDRAGICON, 0, 0) == 0x1234);
    CHECK(SendMessageA(dlg, WM_USER + 6, 0, 0) == 0); /* not handled: the default's */

    /* Tab order: tab stops that are visible and enabled, wrapping. */
    CHECK(GetNextDlgTabItem(dlg, 0, 0) == a);
    CHECK(GetNextDlgTabItem(dlg, a, 0) == b && GetNextDlgTabItem(dlg, b, 0) == a);
    CHECK(GetNextDlgTabItem(dlg, a, 1) == b && GetNextDlgTabItem(dlg, b, 1) == a);
    CHECK(GetNextDlgGroupItem(dlg, a, 0) == b && GetNextDlgGroupItem(dlg, b, 0) == a);
    CHECK(GetNextDlgGroupItem(dlg, a, 1) == b && GetNextDlgGroupItem(dlg, d, 0) == d);

    /* IsDialogMessage: Tab moves the focus and is consumed. */
    CHECK(key(dlg, a, VK_TAB) && GetFocus() == b);
    CHECK(key(dlg, b, VK_TAB) && GetFocus() == a);
    CHECK(!key(dlg, a, 'A'));
    CHECK(!key(dlg, g.owner, VK_TAB)); /* not the dialog's */
    CHECK(!key(0, a, VK_TAB));
    /* Enter is IDOK, unless a default was set; Escape is IDCANCEL. */
    CHECK(SendMessageA(dlg, DM_GETDEFID, 0, 0) == 0);
    CHECK(key(dlg, a, VK_RETURN) && g.cmd_id == 1 && g.cmd_from == c1 && g.cmd_count == 1);
    CHECK(key(dlg, a, VK_ESCAPE) && g.cmd_id == 2 && g.cmd_from == c2);
    CHECK(SendMessageA(dlg, DM_SETDEFID, 104, 0) == 1);
    LRESULT def = SendMessageA(dlg, DM_GETDEFID, 0, 0);
    CHECK((def >> 16) == 0x534B && (def & 0xFFFF) == 104);
    CHECK(key(dlg, a, VK_RETURN) && g.cmd_id == 104 && g.cmd_from == d);
    /* A control that wants every key keeps Enter and Tab. */
    int commands = g.cmd_count;
    CHECK(!key(dlg, d, VK_RETURN) && !key(dlg, d, VK_TAB) && g.cmd_count == commands);

    /* WM_NEXTDLGCTL: next, previous, or a given control. */
    SetFocus(a);
    SendMessageA(dlg, WM_NEXTDLGCTL, 0, 0);
    CHECK(GetFocus() == b);
    SendMessageA(dlg, WM_NEXTDLGCTL, 1, 0);
    CHECK(GetFocus() == a);
    SendMessageA(dlg, WM_NEXTDLGCTL, (WPARAM)(uintptr_t)d, 1);
    CHECK(GetFocus() == d);

    /* WM_CLOSE is a click on Cancel, unless that is disabled. */
    commands = g.cmd_count;
    SendMessageA(dlg, WM_CLOSE, 0, 0);
    CHECK(g.cmd_count == commands + 1 && g.cmd_id == 2 && g.cmd_from == c2 && IsWindow(dlg));
    CHECK(EnableWindow(c2, 0) == 0 && !IsWindowEnabled(c2) && EnableWindow(c2, 0) != 0);
    SendMessageA(dlg, WM_CLOSE, 0, 0);
    CHECK(g.cmd_count == commands + 1);
    CHECK(EnableWindow(c2, 1) != 0 && IsWindowEnabled(c2));

    /* EnableWindow tells the window, and a disabled window loses the focus. */
    SetFocus(a);
    g.enable_count = 0;
    EnableWindow(a, 0);
    CHECK(g.enable_count == 1 && g.last_enable == 0 && GetFocus() == 0);
    EnableWindow(a, 1);
    CHECK(g.enable_count == 2 && g.last_enable == 1);

    /* Text and numbers through the dialog. */
    CHECK(SetDlgItemTextA(dlg, 101, "hi") && GetDlgItemTextA(dlg, 101, buf, sizeof buf) == 2 && buf[0] == 'h');
    CHECK(SendDlgItemMessageA(dlg, 101, WM_GETTEXTLENGTH, 0, 0) == 2);
    BOOL ok = 7;
    CHECK(SetDlgItemInt(dlg, 101, (UINT)-7, 1) && text_is(a, "-7"));
    CHECK((int)GetDlgItemInt(dlg, 101, &ok, 1) == -7 && ok == 1);
    GetDlgItemInt(dlg, 101, &ok, 0);
    CHECK(ok == 0); /* not an unsigned number */
    SetDlgItemInt(dlg, 101, 4000000000u, 0);
    CHECK(GetDlgItemInt(dlg, 101, &ok, 0) == 4000000000u && ok == 1);
    SetDlgItemTextA(dlg, 101, "12x");
    GetDlgItemInt(dlg, 101, &ok, 1);
    CHECK(ok == 0);
    buf[0] = 'x';
    SetLastError(0);
    CHECK(GetDlgItemTextA(dlg, 999, buf, sizeof buf) == 0 && buf[0] == 0 && GetLastError() == ERROR_CONTROL_ID_NOT_FOUND);
    SetLastError(0);
    CHECK(!SetDlgItemTextA(dlg, 999, "x") && GetLastError() == ERROR_CONTROL_ID_NOT_FOUND);

    /* Dialog units. */
    CHECK(GetDialogBaseUnits() == (8u | (16u << 16)));
    RECT units = {10, 20, 30, 40};
    CHECK(MapDialogRect(dlg, &units) && units.left == 20 && units.top == 40 && units.right == 60 && units.bottom == 80);

    /* ---- a Unicode dialog from the same resource ---- */
    HWND wide = CreateDialogParamW(0, TEMPLATEW(300), g.owner, dlgproc, 0);
    unsigned short wbuf[16];
    CHECK(wide && wide != dlg && GetWindowTextW(wide, wbuf, 16) == 4 && wbuf[0] == 'T' && wbuf[3] == 't');
    CHECK(DestroyWindow(wide) && !IsWindow(wide) && !IsWindow(GetDlgItem(wide, 101)));

    /* ---- an extended template: visible, centered, and active ---- */
    HWND ext = CreateDialogParamA(0, TEMPLATE(301), 0, dlgproc, 0);
    CHECK(ext && text_is(ext, "Extended") && IsWindowVisible(ext));
    CHECK(GetParent(ext) == 0 && GetWindow(ext, GW_OWNER) == 0);
    int sw = GetSystemMetrics(0), sh = GetSystemMetrics(1);
    CHECK(GetWindowRect(ext, &r) && r.right - r.left == 166 && r.bottom - r.top == 80 + 23 + 6);
    CHECK((r.left + r.right) / 2 - sw / 2 <= 1 && sw / 2 - (r.left + r.right) / 2 <= 1);
    CHECK((r.top + r.bottom) / 2 - sh / 2 <= 1 && sh / 2 - (r.top + r.bottom) / 2 <= 1);
    HWND one = GetDlgItem(ext, 201);
    CHECK(one && (GetWindowLongPtrA(one, GWL_EXSTYLE) & 0x200)); /* WS_EX_CLIENTEDGE */
    CHECK(GetActiveWindow() == ext && GetFocus() == one);
    CHECK(DestroyWindow(ext)); /* a visible window would leave WM_PAINT in the queue below */

    /* ---- a control that cannot be made ---- */
    SetLastError(0);
    CHECK(CreateDialogParamA(0, TEMPLATE(302), 0, dlgproc, 0) == 0 && GetLastError() == ERROR_CANNOT_FIND_WND_CLASS);
    CHECK(FindWindowA(0, "Combobox") == 0); /* nothing was left behind */
    HWND lenient = CreateDialogParamA(0, TEMPLATE(303), 0, dlgproc, 0);
    SetLastError(0);
    CHECK(lenient && GetDlgItem(lenient, 5) == 0 && GetLastError() == ERROR_CONTROL_ID_NOT_FOUND);
    CHECK(GetDlgItem(lenient, 6) != 0);
    SetLastError(0);
    CHECK(CreateDialogParamA(0, TEMPLATE(999), 0, dlgproc, 0) == 0 && GetLastError() == ERROR_RESOURCE_NAME_NOT_FOUND);

    /* ---- modal: the owner is disabled meanwhile, and the result is EndDialog's ---- */
    g.init_count = 0;
    INT_PTR result = DialogBoxParamA(0, TEMPLATE(300), g.owner, dlgproc, 0x5151);
    CHECK(result == 42 && g.init_count == 1);
    CHECK(g.owner_enabled_at_init == 0 && IsWindowEnabled(g.owner));
    CHECK(!IsWindow(g.dlg_seen));
    MSG msg;
    CHECK(!PeekMessageA(&msg, 0, 0, 0, PM_REMOVE)); /* nothing left in the queue */

    /* A modal dialog that cannot be made returns -1 and leaves the owner alone. */
    SetLastError(0);
    CHECK(DialogBoxParamA(0, TEMPLATE(302), g.owner, dlgproc, 0) == -1 && GetLastError() == ERROR_CANNOT_FIND_WND_CLASS);
    CHECK(IsWindowEnabled(g.owner));
    SetLastError(0);
    CHECK(DialogBoxParamA(0, TEMPLATE(999), g.owner, dlgproc, 0) == -1 && GetLastError() == ERROR_RESOURCE_NAME_NOT_FOUND);
    SetLastError(0);
    CHECK(DialogBoxParamA(0, TEMPLATE(300), (HWND)0x1234, dlgproc, 0) == -1 && GetLastError() == 1400);

    /* WM_QUIT ends a modal dialog and is left for the program's own loop. */
    result = DialogBoxParamA(0, TEMPLATE(300), g.owner, dlgproc, 0x7777);
    CHECK(result == 0 && IsWindowEnabled(g.owner) && !IsWindow(g.dlg_seen));
    CHECK(GetMessageA(&msg, 0, 0, 0) == 0 && msg.wParam == 7);

    /* Destroying the owner destroys the dialogs it owns. */
    CHECK(IsWindow(dlg));
    CHECK(DestroyWindow(g.owner));
    CHECK(!IsWindow(dlg) && !IsWindow(a));

    ExitProcess(first_failed);
    return 0xFFFF;
}
