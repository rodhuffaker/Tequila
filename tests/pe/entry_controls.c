/*
 * Exercises the standard controls through user32 (TQ46): STATIC, BUTTON
 * (push, default push, check box, three-state, radio, group box) and a
 * single-line EDIT, made with CreateWindowEx and from a dialog template.
 * Messages are sent directly, since what is being checked is what each
 * control does with them: BM_*, EM_*, mouse and keyboard messages, the
 * WM_COMMAND notifications to the parent, WM_GETDLGCODE, ANSI and Unicode
 * callers, and a dialog of real controls (Enter on a default and a focused
 * button, DM_SETDEFID, radio groups, IsDlgButtonChecked). The main window
 * is left showing, painted, for the harness to look at. Exits with 0 if
 * every check held, else 1 + the line of the first that did not.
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
typedef struct { int32_t x, y; } POINT;
typedef struct { HWND hwnd; UINT message; WPARAM wParam; LPARAM lParam; DWORD time; POINT pt; } MSG;

__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);
__declspec(dllimport) DWORD __stdcall GetLastError(void);

__declspec(dllimport) ATOM __stdcall RegisterClassExA(const WNDCLASSEXA *wc);
__declspec(dllimport) HWND __stdcall CreateWindowExA(DWORD ex, const char *cls, const char *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) HWND __stdcall CreateWindowExW(DWORD ex, const unsigned short *cls, const unsigned short *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) BOOL __stdcall DestroyWindow(HWND hwnd);
__declspec(dllimport) BOOL __stdcall EnableWindow(HWND hwnd, BOOL enable);
__declspec(dllimport) BOOL __stdcall IsWindowUnicode(HWND hwnd);
__declspec(dllimport) int __stdcall GetClassNameA(HWND hwnd, char *buf, int max);
__declspec(dllimport) int __stdcall GetWindowTextA(HWND hwnd, char *buf, int max);
__declspec(dllimport) int __stdcall GetWindowTextW(HWND hwnd, unsigned short *buf, int max);
__declspec(dllimport) BOOL __stdcall SetWindowTextA(HWND hwnd, const char *text);
__declspec(dllimport) int64_t __stdcall GetWindowLongPtrA(HWND hwnd, int index);
__declspec(dllimport) HWND __stdcall GetFocus(void);
__declspec(dllimport) HWND __stdcall SetFocus(HWND hwnd);
__declspec(dllimport) HWND __stdcall GetCapture(void);
__declspec(dllimport) LRESULT __stdcall SendMessageA(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) LRESULT __stdcall SendMessageW(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) BOOL __stdcall PostMessageA(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) BOOL __stdcall PeekMessageA(MSG *msg, HWND hwnd, UINT min, UINT max, UINT remove);
__declspec(dllimport) LRESULT __stdcall DispatchMessageA(const MSG *msg);
__declspec(dllimport) HWND __stdcall CreateDialogParamA(HANDLE inst, const char *name, HWND parent, DLGPROC proc, LPARAM param);
__declspec(dllimport) INT_PTR __stdcall DialogBoxParamA(HANDLE inst, const char *name, HWND parent, DLGPROC proc, LPARAM param);
__declspec(dllimport) BOOL __stdcall EndDialog(HWND dlg, INT_PTR result);
__declspec(dllimport) BOOL __stdcall IsDialogMessageA(HWND dlg, MSG *msg);
__declspec(dllimport) HWND __stdcall GetDlgItem(HWND dlg, int id);
__declspec(dllimport) HWND __stdcall GetNextDlgTabItem(HWND dlg, HWND ctl, BOOL previous);
__declspec(dllimport) BOOL __stdcall SetDlgItemTextA(HWND dlg, int id, const char *text);
__declspec(dllimport) UINT __stdcall GetDlgItemTextA(HWND dlg, int id, char *buf, int max);
__declspec(dllimport) BOOL __stdcall CheckDlgButton(HWND dlg, int id, UINT check);
__declspec(dllimport) UINT __stdcall IsDlgButtonChecked(HWND dlg, int id);
__declspec(dllimport) BOOL __stdcall CheckRadioButton(HWND dlg, int first, int last, int checked);

#define WS_POPUP 0x80000000u
#define WS_CHILD 0x40000000u
#define WS_VISIBLE 0x10000000u
#define WS_BORDER 0x00800000u
#define WS_TABSTOP 0x00010000u
#define WS_GROUP 0x00020000u
#define WS_EX_CLIENTEDGE 0x200
#define WM_ENABLE 0x000A
#define WM_COMMAND 0x0111
#define WM_INITDIALOG 0x0110
#define WM_KEYDOWN 0x0100
#define WM_KEYUP 0x0101
#define WM_CHAR 0x0102
#define WM_LBUTTONDOWN 0x0201
#define WM_LBUTTONUP 0x0202
#define WM_MOUSEMOVE 0x0200
#define WM_GETDLGCODE 0x0087
#define WM_APP 0x8000
#define WM_CLOSE 0x0010
#define BM_GETCHECK 0xF0
#define BM_SETCHECK 0xF1
#define BM_GETSTATE 0xF2
#define BM_SETSTYLE 0xF4
#define BM_CLICK 0xF5
#define EM_GETSEL 0xB0
#define EM_SETSEL 0xB1
#define EM_GETMODIFY 0xB8
#define EM_REPLACESEL 0xC2
#define EM_SETLIMITTEXT 0xC5
#define EM_SETPASSWORDCHAR 0xCC
#define EM_SETREADONLY 0xCF
#define EM_GETPASSWORDCHAR 0xD2
#define EM_GETLIMITTEXT 0xD5
#define EN_SETFOCUS 0x100
#define EN_KILLFOCUS 0x200
#define EN_CHANGE 0x300
#define EN_UPDATE 0x400
#define DM_GETDEFID 0x400
#define DM_SETDEFID 0x401
#define BS_PUSHBUTTON 0
#define BS_DEFPUSHBUTTON 1
#define BS_AUTOCHECKBOX 3
#define BS_AUTO3STATE 6
#define BS_GROUPBOX 7
#define BS_AUTORADIOBUTTON 9
#define ES_UPPERCASE 0x8
#define ES_PASSWORD 0x20
#define ES_READONLY 0x800
#define ES_NUMBER 0x2000
#define VK_SPACE 0x20
#define VK_RETURN 0x0D
#define VK_LEFT 0x25
#define VK_DELETE 0x2E
#define VK_TAB 0x09
#define GWL_STYLE (-16)
#define PM_REMOVE 1
#define COLOR_WINDOW 5
#define MK_LBUTTON 1
#define MAKELP(x, y) ((LPARAM)(((uint16_t)(x)) | ((uint32_t)((uint16_t)(y)) << 16)))
#define TEMPLATE(n) ((const char *)(uintptr_t)(n))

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

/* Every WM_COMMAND a parent got: the control id, the notification, who. */
typedef struct { UINT id, code; HWND from; } Command;
static Command log[64];
static int log_count;
static void log_clear(void) { log_count = 0; }
static int logged(UINT id, UINT code) {
    for (int i = 0; i < log_count; i++)
        if (log[i].id == id && log[i].code == code) return 1;
    return 0;
}
static int count_of(UINT id, UINT code) {
    int n = 0;
    for (int i = 0; i < log_count; i++)
        if (log[i].id == id && log[i].code == code) n++;
    return n;
}
static void note(WPARAM w, LPARAM l) {
    if (log_count < 64) {
        log[log_count].id = (UINT)(w & 0xFFFF);
        log[log_count].code = (UINT)((w >> 16) & 0xFFFF);
        log[log_count].from = (HWND)(uintptr_t)l;
        log_count++;
    }
}

static LRESULT __stdcall main_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_COMMAND) note(w, l);
    return DefWindowProcA(h, m, w, l);
}

static int modal_mode;
static INT_PTR __stdcall dlgproc(HWND h, UINT m, WPARAM w, LPARAM l) {
    switch (m) {
    case WM_INITDIALOG:
        if (l == 0x6161) PostMessageA(h, WM_APP, 0, 0);
        return 1;
    case WM_COMMAND:
        note(w, l);
        if (modal_mode && (w & 0xFFFF) == 1) EndDialog(h, 77); /* OK ends the modal dialog */
        return 0;
    case WM_APP:
        SendMessageA(GetDlgItem(h, 1), BM_CLICK, 0, 0);
        return 1;
    }
    return 0;
}

static int text_is(HWND h, const char *want) {
    char buf[64];
    int n = GetWindowTextA(h, buf, sizeof buf);
    int i = 0;
    while (want[i] && buf[i] == want[i]) i++;
    return want[i] == 0 && buf[i] == 0 && n == i;
}
static void type(HWND h, const char *s) {
    for (; *s; s++) SendMessageA(h, WM_CHAR, (WPARAM)(unsigned char)*s, 0);
}
static void sel(HWND h, unsigned *start, unsigned *end) {
    SendMessageA(h, EM_GETSEL, (WPARAM)start, (LPARAM)end);
}
static int selection_is(HWND h, unsigned a, unsigned b) {
    unsigned s = 99, e = 99;
    sel(h, &s, &e);
    return s == a && e == b;
}
static BOOL key(HWND dlg, HWND target, WPARAM vk) {
    MSG msg = {target, WM_KEYDOWN, vk, 0, 0, {0, 0}};
    return IsDialogMessageA(dlg, &msg);
}
static void pump(void) {
    MSG msg;
    while (PeekMessageA(&msg, 0, 0, 0, PM_REMOVE)) DispatchMessageA(&msg);
}

static HWND child(const char *cls, const char *text, DWORD style, DWORD ex, int x, int y, int w, int h, int id, HWND parent) {
    return CreateWindowExA(ex, cls, text, WS_CHILD | WS_VISIBLE | style, x, y, w, h, parent, (HANDLE)(uintptr_t)id, 0, 0);
}

unsigned entry(void) {
    char buf[64];
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = main_proc;
    wc.hbrBackground = (HANDLE)(COLOR_WINDOW + 1);
    wc.lpszClassName = "CtlMain";
    CHECK(RegisterClassExA(&wc));
    HWND main = CreateWindowExA(0, "CtlMain", "Controls", WS_POPUP | WS_VISIBLE, 0, 0, 240, 150, 0, 0, 0, 0);
    CHECK(main);

    /* ---- STATIC ---- */
    HWND st = child("STATIC", "&Hello world", 0, 0, 4, 4, 100, 20, 10, main);
    CHECK(st && GetClassNameA(st, buf, sizeof buf) == 6 && buf[0] == 'S');
    CHECK(text_is(st, "&Hello world")); /* the text is kept as given; only the drawing hides the & */
    CHECK(SendMessageA(st, WM_GETDLGCODE, 0, 0) == 0x100);
    CHECK(SetWindowTextA(st, "Changed") && text_is(st, "Changed"));
    static const unsigned short wide_name[] = {'W', 'i', 'd', 'e', 0};
    static const unsigned short static_class[] = {'S', 'T', 'A', 'T', 'I', 'C', 0};
    HWND stw = CreateWindowExW(0, static_class, wide_name, WS_CHILD | WS_VISIBLE, 110, 4, 60, 12, main, (HANDLE)11, 0, 0);
    unsigned short wbuf[16];
    CHECK(stw && IsWindowUnicode(stw) && !IsWindowUnicode(st));
    CHECK(GetWindowTextW(stw, wbuf, 16) == 4 && wbuf[0] == 'W' && wbuf[3] == 'e');
    CHECK(text_is(stw, "Wide")); /* an ANSI caller gets it converted */

    /* ---- BUTTON: push ---- */
    HWND push = child("BUTTON", "OK", BS_PUSHBUTTON | WS_TABSTOP, 0, 4, 30, 60, 20, 20, main);
    HWND defp = child("BUTTON", "Default", BS_DEFPUSHBUTTON, 0, 70, 30, 60, 20, 23, main);
    HWND group = child("BUTTON", "Box", BS_GROUPBOX, 0, 140, 28, 90, 44, 24, main);
    CHECK(push && defp && group);
    CHECK((SendMessageA(push, WM_GETDLGCODE, 0, 0) & 0x2030) == 0x2020); /* DLGC_BUTTON | DLGC_UNDEFPUSHBUTTON */
    CHECK((SendMessageA(defp, WM_GETDLGCODE, 0, 0) & 0x2030) == 0x2010);
    log_clear();
    SendMessageA(push, BM_CLICK, 0, 0);
    CHECK(count_of(20, 0) == 1 && log[0].from == push);
    SendMessageA(group, BM_CLICK, 0, 0);
    CHECK(log_count == 1); /* a group box does not click */
    EnableWindow(push, 0);
    SendMessageA(push, BM_CLICK, 0, 0);
    CHECK(log_count == 1); /* nor does a disabled button */
    EnableWindow(push, 1);

    /* The mouse: down presses and takes the focus and capture, up inside clicks. */
    log_clear();
    SendMessageA(push, WM_LBUTTONDOWN, MK_LBUTTON, MAKELP(5, 5));
    CHECK((SendMessageA(push, BM_GETSTATE, 0, 0) & 4) && GetCapture() == push && GetFocus() == push);
    CHECK((SendMessageA(push, BM_GETSTATE, 0, 0) & 8)); /* BST_FOCUS */
    CHECK(log_count == 0);
    SendMessageA(push, WM_LBUTTONUP, 0, MAKELP(5, 5));
    CHECK(!(SendMessageA(push, BM_GETSTATE, 0, 0) & 4) && GetCapture() == 0 && count_of(20, 0) == 1);
    /* Dragged off and released outside: no click. */
    log_clear();
    SendMessageA(push, WM_LBUTTONDOWN, MK_LBUTTON, MAKELP(5, 5));
    SendMessageA(push, WM_MOUSEMOVE, MK_LBUTTON, MAKELP(500, 5));
    CHECK(!(SendMessageA(push, BM_GETSTATE, 0, 0) & 4));
    SendMessageA(push, WM_MOUSEMOVE, MK_LBUTTON, MAKELP(6, 6));
    CHECK((SendMessageA(push, BM_GETSTATE, 0, 0) & 4)); /* and back on again */
    SendMessageA(push, WM_MOUSEMOVE, MK_LBUTTON, MAKELP(500, 5));
    SendMessageA(push, WM_LBUTTONUP, 0, MAKELP(500, 5));
    CHECK(log_count == 0 && GetCapture() == 0);
    /* The space bar. */
    SendMessageA(push, WM_KEYDOWN, VK_SPACE, 0);
    CHECK((SendMessageA(push, BM_GETSTATE, 0, 0) & 4) && log_count == 0);
    SendMessageA(push, WM_KEYUP, VK_SPACE, 0);
    CHECK(count_of(20, 0) == 1);
    /* Losing the focus lets go. */
    SendMessageA(push, WM_KEYDOWN, VK_SPACE, 0);
    SetFocus(defp);
    CHECK(!(SendMessageA(push, BM_GETSTATE, 0, 0) & 4));
    /* BM_SETSTYLE changes the type. */
    SendMessageA(push, BM_SETSTYLE, BS_DEFPUSHBUTTON, 1);
    CHECK((GetWindowLongPtrA(push, GWL_STYLE) & 0xF) == BS_DEFPUSHBUTTON);
    SendMessageA(push, BM_SETSTYLE, BS_PUSHBUTTON, 1);

    /* ---- BUTTON: check boxes and radio buttons ---- */
    HWND chk = child("BUTTON", "Check", BS_AUTOCHECKBOX, 0, 4, 54, 60, 12, 21, main);
    HWND tri = child("BUTTON", "Three", BS_AUTO3STATE, 0, 70, 54, 60, 12, 22, main);
    CHECK(SendMessageA(chk, BM_GETCHECK, 0, 0) == 0);
    log_clear();
    SendMessageA(chk, BM_CLICK, 0, 0);
    CHECK(SendMessageA(chk, BM_GETCHECK, 0, 0) == 1 && count_of(21, 0) == 1);
    SendMessageA(chk, BM_CLICK, 0, 0);
    CHECK(SendMessageA(chk, BM_GETCHECK, 0, 0) == 0 && count_of(21, 0) == 2);
    SendMessageA(tri, BM_CLICK, 0, 0);
    CHECK(SendMessageA(tri, BM_GETCHECK, 0, 0) == 1);
    SendMessageA(tri, BM_CLICK, 0, 0);
    CHECK(SendMessageA(tri, BM_GETCHECK, 0, 0) == 2);
    SendMessageA(tri, BM_CLICK, 0, 0);
    CHECK(SendMessageA(tri, BM_GETCHECK, 0, 0) == 0);
    SendMessageA(chk, BM_SETCHECK, 1, 0); /* setting a check does not notify */
    CHECK(SendMessageA(chk, BM_GETCHECK, 0, 0) == 1 && count_of(21, 0) == 2);
    SendMessageA(push, BM_SETCHECK, 1, 0); /* and a push button has none */
    CHECK(SendMessageA(push, BM_GETCHECK, 0, 0) == 0);
    CHECK(CheckDlgButton(main, 22, 2) && IsDlgButtonChecked(main, 22) == 2);
    SetLastError(0);
    CHECK(IsDlgButtonChecked(main, 999) == 0 && GetLastError() == 1421);

    HWND r1 = child("BUTTON", "One", BS_AUTORADIOBUTTON | WS_GROUP, 0, 4, 68, 40, 12, 30, main);
    HWND r2 = child("BUTTON", "Two", BS_AUTORADIOBUTTON, 0, 48, 68, 40, 12, 31, main);
    child("BUTTON", "Three", BS_AUTORADIOBUTTON, 0, 92, 68, 40, 12, 32, main);
    HWND r4 = child("BUTTON", "Other", BS_AUTORADIOBUTTON | WS_GROUP, 0, 4, 82, 40, 12, 33, main);
    CHECK((SendMessageA(r1, WM_GETDLGCODE, 0, 0) & 0x40) == 0x40);
    SendMessageA(r4, BM_CLICK, 0, 0);
    SendMessageA(r2, BM_CLICK, 0, 0);
    CHECK(SendMessageA(r2, BM_GETCHECK, 0, 0) == 1 && SendMessageA(r1, BM_GETCHECK, 0, 0) == 0);
    SendMessageA(r1, BM_CLICK, 0, 0);
    CHECK(SendMessageA(r1, BM_GETCHECK, 0, 0) == 1 && SendMessageA(r2, BM_GETCHECK, 0, 0) == 0);
    CHECK(SendMessageA(r4, BM_GETCHECK, 0, 0) == 1); /* another group: untouched */
    CHECK(CheckRadioButton(main, 30, 32, 32) && IsDlgButtonChecked(main, 32) == 1);
    CHECK(IsDlgButtonChecked(main, 30) == 0 && IsDlgButtonChecked(main, 31) == 0);
    CHECK(!CheckRadioButton(main, 30, 32, 40));

    /* ---- EDIT ---- */
    HWND ed = child("EDIT", "", WS_TABSTOP, WS_EX_CLIENTEDGE, 4, 100, 110, 20, 40, main);
    CHECK(ed && (SendMessageA(ed, WM_GETDLGCODE, 0, 0) & 0x89) == 0x89); /* HASSETSEL | WANTCHARS | WANTARROWS */
    log_clear();
    SetFocus(ed);
    CHECK(logged(40, EN_SETFOCUS));
    log_clear();
    type(ed, "Hi");
    CHECK(text_is(ed, "Hi") && selection_is(ed, 2, 2));
    CHECK(count_of(40, EN_UPDATE) == 2 && count_of(40, EN_CHANGE) == 2);
    CHECK(log[0].code == EN_UPDATE && log[1].code == EN_CHANGE); /* update, then change */
    CHECK(SendMessageA(ed, EM_GETMODIFY, 0, 0) == 1);
    SendMessageA(ed, WM_KEYDOWN, VK_LEFT, 0);
    CHECK(selection_is(ed, 1, 1));
    SendMessageA(ed, WM_CHAR, '!', 0);
    CHECK(text_is(ed, "H!i") && selection_is(ed, 2, 2));
    SendMessageA(ed, WM_CHAR, 8, 0); /* backspace */
    CHECK(text_is(ed, "Hi") && selection_is(ed, 1, 1));
    SendMessageA(ed, WM_KEYDOWN, VK_DELETE, 0);
    CHECK(text_is(ed, "H") && selection_is(ed, 1, 1));
    SendMessageA(ed, WM_CHAR, 8, 0);
    SendMessageA(ed, WM_CHAR, 8, 0); /* nothing left to delete */
    CHECK(text_is(ed, ""));
    log_clear();
    CHECK(SetWindowTextA(ed, "abcdef") && text_is(ed, "abcdef") && count_of(40, EN_CHANGE) == 1);
    CHECK(SendMessageA(ed, EM_GETMODIFY, 0, 0) == 0 && selection_is(ed, 0, 0));
    SendMessageA(ed, EM_SETSEL, 1, 3);
    CHECK(selection_is(ed, 1, 3));
    CHECK((SendMessageA(ed, EM_GETSEL, 0, 0) & 0xFFFF) == 1 && (SendMessageA(ed, EM_GETSEL, 0, 0) >> 16) == 3);
    SendMessageA(ed, WM_CHAR, 'X', 0); /* replaces the selection */
    CHECK(text_is(ed, "aXdef") && selection_is(ed, 2, 2));
    SendMessageA(ed, EM_SETSEL, 0, (LPARAM)-1);
    CHECK(selection_is(ed, 0, 5));
    SendMessageA(ed, WM_CHAR, 1, 0); /* Ctrl+A */
    CHECK(selection_is(ed, 0, 5));
    SendMessageA(ed, EM_SETSEL, 5, 5);
    SendMessageA(ed, EM_REPLACESEL, 0, (LPARAM)"YZ");
    CHECK(text_is(ed, "aXdefYZ") && selection_is(ed, 7, 7));
    /* A click puts the caret between characters, and dragging selects. */
    SendMessageA(ed, WM_LBUTTONDOWN, MK_LBUTTON, MAKELP(2 + 3 * 8, 8));
    CHECK(selection_is(ed, 3, 3) && GetCapture() == ed);
    SendMessageA(ed, WM_MOUSEMOVE, MK_LBUTTON, MAKELP(2 + 5 * 8, 8));
    CHECK(selection_is(ed, 3, 5));
    SendMessageA(ed, WM_LBUTTONUP, 0, MAKELP(2 + 5 * 8, 8));
    CHECK(GetCapture() == 0 && selection_is(ed, 3, 5));
    /* The limit. */
    CHECK(SendMessageA(ed, EM_GETLIMITTEXT, 0, 0) == 32767);
    SetWindowTextA(ed, "");
    SendMessageA(ed, EM_SETLIMITTEXT, 3, 0);
    type(ed, "12345");
    CHECK(text_is(ed, "123") && SendMessageA(ed, EM_GETLIMITTEXT, 0, 0) == 3);
    /* Read-only, and password. */
    SendMessageA(ed, EM_SETREADONLY, 1, 0);
    CHECK(GetWindowLongPtrA(ed, GWL_STYLE) & ES_READONLY);
    SendMessageA(ed, WM_CHAR, '9', 0);
    SendMessageA(ed, WM_CHAR, 8, 0);
    CHECK(text_is(ed, "123"));
    SendMessageA(ed, EM_SETREADONLY, 0, 0);
    SendMessageA(ed, WM_CHAR, 8, 0);
    CHECK(text_is(ed, "12"));
    CHECK(SendMessageA(ed, EM_GETPASSWORDCHAR, 0, 0) == 0);
    SendMessageA(ed, EM_SETPASSWORDCHAR, '#', 0);
    CHECK(SendMessageA(ed, EM_GETPASSWORDCHAR, 0, 0) == '#' && text_is(ed, "12")); /* the text itself is not masked */
    HWND num = child("EDIT", "", ES_NUMBER | WS_BORDER, 0, 120, 100, 50, 14, 41, main);
    type(num, "a7b8");
    CHECK(text_is(num, "78"));
    HWND up = child("EDIT", "", ES_UPPERCASE | ES_PASSWORD, 0, 176, 100, 50, 14, 42, main);
    type(up, "abc");
    CHECK(text_is(up, "ABC") && SendMessageA(up, EM_GETPASSWORDCHAR, 0, 0) == '*');
    /* Losing the focus. */
    log_clear();
    SetFocus(chk);
    CHECK(logged(40, EN_KILLFOCUS));
    /* A Unicode edit control takes ANSI text sent to it, converted. */
    static const unsigned short edit_class[] = {'E', 'D', 'I', 'T', 0};
    static const unsigned short empty[] = {0};
    HWND ew = CreateWindowExW(0, edit_class, empty, WS_CHILD | WS_VISIBLE, 176, 120, 50, 14, main, (HANDLE)43, 0, 0);
    CHECK(ew && IsWindowUnicode(ew));
    SendMessageA(ew, EM_REPLACESEL, 0, (LPARAM)"abc");
    CHECK(GetWindowTextW(ew, wbuf, 16) == 3 && wbuf[0] == 'a' && wbuf[2] == 'c');
    SendMessageW(ew, WM_CHAR, 0x263A, 0);
    CHECK(GetWindowTextW(ew, wbuf, 16) == 4 && wbuf[3] == 0x263A);

    /* Everything paints without complaint, and the window is left showing. */
    pump();

    /* ---- a dialog of real controls ---- */
    log_clear();
    HWND dlg = CreateDialogParamA(0, TEMPLATE(400), main, dlgproc, 0);
    CHECK(dlg);
    HWND name = GetDlgItem(dlg, 502), cb = GetDlgItem(dlg, 503);
    HWND one = GetDlgItem(dlg, 505), two = GetDlgItem(dlg, 506);
    HWND ok = GetDlgItem(dlg, 1), cancel = GetDlgItem(dlg, 2);
    CHECK(name && cb && one && two && ok && cancel && GetDlgItem(dlg, 501) && GetDlgItem(dlg, 504));
    CHECK(GetNextDlgTabItem(dlg, 0, 0) == name && GetFocus() == name); /* the first tab stop had the focus */
    CHECK(selection_is(name, 0, 0));
    CHECK(GetNextDlgTabItem(dlg, name, 0) == cb);
    CHECK((GetWindowLongPtrA(ok, GWL_STYLE) & 0xF) == BS_DEFPUSHBUTTON);
    LRESULT def = SendMessageA(dlg, DM_GETDEFID, 0, 0);
    CHECK((def >> 16) == 0x534B && (def & 0xFFFF) == 1);
    CHECK(SetDlgItemTextA(dlg, 502, "bob") && GetDlgItemTextA(dlg, 502, buf, sizeof buf) == 3);
    SetFocus(name);
    CHECK(key(dlg, name, VK_TAB) && GetFocus() == cb);
    CHECK(key(dlg, cb, VK_TAB) && GetFocus() == one); /* the group box is no tab stop */
    /* Tabbing round into an edit control selects its text. */
    SetFocus(cancel);
    CHECK(key(dlg, cancel, VK_TAB) && GetFocus() == name && selection_is(name, 0, 3));
    /* Enter on the edit control presses the default button; on a push button, that button. */
    SetFocus(name);
    log_clear();
    CHECK(key(dlg, name, VK_RETURN));
    CHECK(log_count == 1 && log[0].id == 1 && log[0].code == 0 && log[0].from == ok);
    SetFocus(cancel);
    log_clear();
    CHECK(key(dlg, cancel, VK_RETURN));
    CHECK(log_count == 1 && log[0].id == 2 && log[0].from == cancel);
    /* A different default. */
    SendMessageA(dlg, DM_SETDEFID, 2, 0);
    CHECK((GetWindowLongPtrA(ok, GWL_STYLE) & 0xF) == BS_PUSHBUTTON && (GetWindowLongPtrA(cancel, GWL_STYLE) & 0xF) == BS_DEFPUSHBUTTON);
    /* Radio buttons in the dialog. */
    SendMessageA(two, BM_CLICK, 0, 0);
    CHECK(IsDlgButtonChecked(dlg, 506) == 1 && IsDlgButtonChecked(dlg, 505) == 0);
    CheckDlgButton(dlg, 503, 1);
    CHECK(IsDlgButtonChecked(dlg, 503) == 1);
    CHECK(DestroyWindow(dlg));
    pump();

    /* A modal dialog ended by pressing its OK button. */
    log_clear();
    modal_mode = 1;
    INT_PTR result = DialogBoxParamA(0, TEMPLATE(400), main, dlgproc, 0x6161);
    CHECK(result == 77 && logged(1, 0));

    ExitProcess(first_failed);
    return 0xFFFF;
}
