/*
 * Exercises the COMBOBOX control through user32 (TQ49), in its three styles:
 * CBS_DROPDOWNLIST (the choice shown, a button to drop the list down),
 * CBS_DROPDOWN (an edit control as well) and CBS_SIMPLE (the list always
 * showing). The CB_* messages, the height the window keeps to, the edit
 * control and list it is built of, dropping down (a pop-up list owned by the
 * combo box, which has the mouse while it is down), choosing and backing
 * out with the keyboard and mouse, the CBN_* notifications in the order
 * Windows sends them, ANSI and Unicode callers, and a dialog holding two.
 * The main window is left showing, painted. Exits with 0 if every check
 * held, else 1 + the line of the first that did not.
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
typedef struct { int32_t left, top, right, bottom; } RECT;

__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);
__declspec(dllimport) ATOM __stdcall RegisterClassExA(const WNDCLASSEXA *wc);
__declspec(dllimport) HWND __stdcall CreateWindowExA(DWORD ex, const char *cls, const char *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) HWND __stdcall CreateWindowExW(DWORD ex, const unsigned short *cls, const unsigned short *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) BOOL __stdcall DestroyWindow(HWND hwnd);
__declspec(dllimport) BOOL __stdcall IsWindow(HWND hwnd);
__declspec(dllimport) BOOL __stdcall IsWindowVisible(HWND hwnd);
__declspec(dllimport) HWND __stdcall GetParent(HWND hwnd);
__declspec(dllimport) HWND __stdcall GetWindow(HWND hwnd, UINT cmd);
__declspec(dllimport) HWND __stdcall FindWindowA(const char *cls, const char *name);
__declspec(dllimport) int __stdcall GetClassNameA(HWND hwnd, char *buf, int max);
__declspec(dllimport) int __stdcall GetWindowTextA(HWND hwnd, char *buf, int max);
__declspec(dllimport) int __stdcall GetWindowTextLengthA(HWND hwnd);
__declspec(dllimport) int __stdcall GetWindowTextW(HWND hwnd, unsigned short *buf, int max);
__declspec(dllimport) BOOL __stdcall SetWindowTextA(HWND hwnd, const char *text);
__declspec(dllimport) BOOL __stdcall GetWindowRect(HWND hwnd, RECT *r);
__declspec(dllimport) BOOL __stdcall GetClientRect(HWND hwnd, RECT *r);
__declspec(dllimport) HWND __stdcall GetFocus(void);
__declspec(dllimport) HWND __stdcall SetFocus(HWND hwnd);
__declspec(dllimport) HWND __stdcall GetCapture(void);
__declspec(dllimport) LRESULT __stdcall SendMessageA(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) LRESULT __stdcall SendMessageW(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) BOOL __stdcall PeekMessageA(MSG *msg, HWND hwnd, UINT min, UINT max, UINT remove);
__declspec(dllimport) LRESULT __stdcall DispatchMessageA(const MSG *msg);
__declspec(dllimport) HWND __stdcall CreateDialogParamA(HANDLE inst, const char *name, HWND parent, DLGPROC proc, LPARAM param);
__declspec(dllimport) HWND __stdcall GetDlgItem(HWND dlg, int id);
__declspec(dllimport) LRESULT __stdcall SendDlgItemMessageA(HWND dlg, int id, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) BOOL __stdcall IsDialogMessageA(HWND dlg, MSG *msg);
__declspec(dllimport) HWND __stdcall GetNextDlgTabItem(HWND dlg, HWND ctl, BOOL previous);

#define WS_POPUP 0x80000000u
#define WS_CHILD 0x40000000u
#define WS_VISIBLE 0x10000000u
#define WS_VSCROLL 0x00200000u
#define WS_TABSTOP 0x00010000u
#define WM_KEYDOWN 0x0100
#define WM_CHAR 0x0102
#define WM_COMMAND 0x0111
#define WM_MOUSEMOVE 0x0200
#define WM_LBUTTONDOWN 0x0201
#define WM_LBUTTONUP 0x0202
#define WM_GETDLGCODE 0x87
#define CBS_SIMPLE 1
#define CBS_DROPDOWN 2
#define CBS_DROPDOWNLIST 3
#define CBS_SORT 0x100
#define CB_GETEDITSEL 0x140
#define CB_LIMITTEXT 0x141
#define CB_SETEDITSEL 0x142
#define CB_ADDSTRING 0x143
#define CB_DELETESTRING 0x144
#define CB_GETCOUNT 0x146
#define CB_GETCURSEL 0x147
#define CB_GETLBTEXT 0x148
#define CB_GETLBTEXTLEN 0x149
#define CB_INSERTSTRING 0x14A
#define CB_RESETCONTENT 0x14B
#define CB_FINDSTRING 0x14C
#define CB_SELECTSTRING 0x14D
#define CB_SETCURSEL 0x14E
#define CB_SHOWDROPDOWN 0x14F
#define CB_GETITEMDATA 0x150
#define CB_SETITEMDATA 0x151
#define CB_GETDROPPEDCONTROLRECT 0x152
#define CB_GETDROPPEDSTATE 0x157
#define CB_FINDSTRINGEXACT 0x158
#define CBN_SELCHANGE 1
#define CBN_SETFOCUS 3
#define CBN_KILLFOCUS 4
#define CBN_EDITCHANGE 5
#define CBN_EDITUPDATE 6
#define CBN_DROPDOWN 7
#define CBN_CLOSEUP 8
#define CBN_SELENDOK 9
#define CBN_SELENDCANCEL 10
#define CB_ERR ((LRESULT)-1)
#define LB_GETCURSEL 0x188
#define EM_GETSEL 0xB0
#define VK_RETURN 0x0D
#define VK_ESCAPE 0x1B
#define VK_F4 0x73
#define VK_UP 0x26
#define VK_DOWN 0x28
#define VK_TAB 0x09
#define MK_LBUTTON 1
#define COLOR_WINDOW 5
#define PM_REMOVE 1
#define GW_OWNER 4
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

/* The notifications a parent got, in order: id and code. */
typedef struct { UINT id, code; } Note;
static Note log[64];
static int log_count;
static void log_clear(void) { log_count = 0; }
static LRESULT __stdcall main_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_COMMAND && log_count < 64) {
        log[log_count].id = (UINT)(w & 0xFFFF);
        log[log_count].code = (UINT)((w >> 16) & 0xFFFF);
        log_count++;
    }
    return DefWindowProcA(h, m, w, l);
}
/* Whether the notifications from `id` were exactly these codes. */
static int said(UINT id, const UINT *codes, int n) {
    int seen = 0;
    for (int i = 0; i < log_count; i++) {
        if (log[i].id != id) continue;
        if (seen >= n || log[i].code != codes[seen]) return 0;
        seen++;
    }
    return seen == n;
}
static int count(UINT id, UINT code) {
    int n = 0;
    for (int i = 0; i < log_count; i++)
        if (log[i].id == id && log[i].code == code) n++;
    return n;
}
static INT_PTR __stdcall dlgproc(HWND h, UINT m, WPARAM w, LPARAM l) {
    (void)h; (void)w; (void)l;
    return m == 0x110;
}

static HWND child(const char *cls, DWORD style, int x, int y, int w, int h, int id, HWND parent) {
    return CreateWindowExA(0, cls, "", WS_CHILD | WS_VISIBLE | style, x, y, w, h, parent, (HANDLE)(uintptr_t)id, 0, 0);
}
static int text_is(HWND h, const char *want) {
    char buf[64];
    int n = GetWindowTextA(h, buf, sizeof buf);
    int i = 0;
    while (want[i] && buf[i] == want[i]) i++;
    return want[i] == 0 && buf[i] == 0 && n == i;
}
static int item_is(HWND cb, int index, const char *want) {
    char buf[64];
    LRESULT n = SendMessageA(cb, CB_GETLBTEXT, (WPARAM)index, (LPARAM)buf);
    int i = 0;
    while (want[i] && buf[i] == want[i]) i++;
    return n == i && want[i] == 0 && buf[i] == 0;
}
static void colors(HWND cb) {
    static const char *names[] = {"red", "green", "blue", "yellow"};
    for (int i = 0; i < 4; i++) SendMessageA(cb, CB_ADDSTRING, 0, (LPARAM)names[i]);
}
static void pump(void) {
    MSG msg;
    while (PeekMessageA(&msg, 0, 0, 0, PM_REMOVE)) DispatchMessageA(&msg);
}
/* The drop-down list: the only top-level list box there is. */
static HWND popup(void) { return FindWindowA("LISTBOX", 0); }

unsigned entry(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = main_proc;
    wc.hbrBackground = (HANDLE)(COLOR_WINDOW + 1);
    wc.lpszClassName = "ComboMain";
    CHECK(RegisterClassExA(&wc));
    HWND main = CreateWindowExA(0, "ComboMain", "Combos", WS_POPUP | WS_VISIBLE, 0, 0, 340, 260, 0, 0, 0, 0);
    CHECK(main);
    RECT r;
    char buf[64];

    /* ---- CBS_DROPDOWNLIST ---- */
    HWND cbl = child("COMBOBOX", CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP, 4, 4, 120, 100, 80, main);
    CHECK(cbl && GetClassNameA(cbl, buf, sizeof buf) == 8 && buf[0] == 'C');
    /* Only the box is the window; the rest of the height is for the list to drop into. */
    CHECK(GetWindowRect(cbl, &r) && r.right - r.left == 120 && r.bottom - r.top == 20);
    CHECK(SendMessageA(cbl, CB_GETDROPPEDCONTROLRECT, 0, (LPARAM)&r) && r.bottom - r.top == 100);
    CHECK(!popup() || !IsWindowVisible(popup())); /* the list exists, hidden */
    colors(cbl);
    CHECK(SendMessageA(cbl, CB_GETCOUNT, 0, 0) == 4 && item_is(cbl, 1, "green") && SendMessageA(cbl, CB_GETLBTEXTLEN, 1, 0) == 5);
    CHECK(SendMessageA(cbl, CB_GETLBTEXT, 9, (LPARAM)buf) == CB_ERR);
    CHECK(SendMessageA(cbl, CB_GETCURSEL, 0, 0) == CB_ERR && text_is(cbl, ""));
    CHECK(SendMessageA(cbl, CB_SETCURSEL, 2, 0) == 2 && SendMessageA(cbl, CB_GETCURSEL, 0, 0) == 2);
    CHECK(text_is(cbl, "blue") && GetWindowTextLengthA(cbl) == 4); /* the text is the choice */
    CHECK(SendMessageA(cbl, CB_FINDSTRING, (WPARAM)-1, (LPARAM)"g") == 1 && SendMessageA(cbl, CB_FINDSTRINGEXACT, (WPARAM)-1, (LPARAM)"BLUE") == 2);
    CHECK(SendMessageA(cbl, CB_SELECTSTRING, (WPARAM)-1, (LPARAM)"y") == 3 && text_is(cbl, "yellow"));
    CHECK(SendMessageA(cbl, CB_SETITEMDATA, 0, 77) == 0 && SendMessageA(cbl, CB_GETITEMDATA, 0, 0) == 77);
    CHECK(SendMessageA(cbl, CB_INSERTSTRING, 0, (LPARAM)"pink") == 0 && item_is(cbl, 1, "red") && SendMessageA(cbl, CB_GETCURSEL, 0, 0) == 4);
    CHECK(SendMessageA(cbl, CB_DELETESTRING, 0, 0) == 4);
    CHECK(SendMessageA(cbl, CB_SETCURSEL, (WPARAM)-1, 0) == CB_ERR && text_is(cbl, "") && SendMessageA(cbl, CB_GETCURSEL, 0, 0) == CB_ERR);
    CHECK(SendMessageA(cbl, CB_GETEDITSEL, 0, 0) == CB_ERR); /* a list combo box has no edit control */
    CHECK(GetDlgItem(cbl, 0x3E9) == 0);
    CHECK(SendMessageA(cbl, WM_GETDLGCODE, 0, 0) == 0x81);

    /* Dropping down: a pop-up list under the box, owned by the combo box, holding the mouse. */
    log_clear();
    CHECK(SendMessageA(cbl, CB_SHOWDROPDOWN, 1, 0) == 1 && SendMessageA(cbl, CB_GETDROPPEDSTATE, 0, 0) == 1);
    HWND list = popup();
    CHECK(list && IsWindowVisible(list) && GetParent(list) == cbl && GetWindow(list, GW_OWNER) == cbl);
    CHECK(GetWindowRect(list, &r) && r.left == 4 && r.top == 24 && r.right - r.left == 120);
    CHECK(r.bottom - r.top == 4 * 12 + 2 && GetCapture() == list); /* as tall as its four items */
    { UINT want[] = {CBN_DROPDOWN}; CHECK(said(80, want, 1)); }
    CHECK(SendMessageA(cbl, WM_GETDLGCODE, 0, 0) == 4); /* DLGC_WANTALLKEYS while it is down */
    /* The keyboard moves the highlight, and the text follows it. */
    SendMessageA(cbl, WM_KEYDOWN, VK_DOWN, 0);
    CHECK(SendMessageA(list, LB_GETCURSEL, 0, 0) == 0 && text_is(cbl, "red"));
    SendMessageA(cbl, WM_KEYDOWN, VK_DOWN, 0);
    CHECK(SendMessageA(list, LB_GETCURSEL, 0, 0) == 1);
    /* Enter chooses: SELENDOK, CLOSEUP, then SELCHANGE. */
    log_clear();
    SendMessageA(cbl, WM_KEYDOWN, VK_RETURN, 0);
    { UINT want[] = {CBN_SELENDOK, CBN_CLOSEUP, CBN_SELCHANGE}; CHECK(said(80, want, 3)); }
    CHECK(!IsWindowVisible(list) && GetCapture() == 0 && SendMessageA(cbl, CB_GETDROPPEDSTATE, 0, 0) == 0);
    CHECK(text_is(cbl, "green") && SendMessageA(cbl, CB_GETCURSEL, 0, 0) == 1);
    /* Escape backs out: the choice is what it was. */
    SendMessageA(cbl, CB_SHOWDROPDOWN, 1, 0);
    SendMessageA(cbl, WM_KEYDOWN, VK_DOWN, 0);
    CHECK(text_is(cbl, "blue"));
    log_clear();
    SendMessageA(cbl, WM_KEYDOWN, VK_ESCAPE, 0);
    { UINT want[] = {CBN_SELENDCANCEL, CBN_CLOSEUP}; CHECK(said(80, want, 2)); }
    CHECK(text_is(cbl, "green") && !IsWindowVisible(list));
    /* Choosing what is already chosen says nothing about a change. */
    SendMessageA(cbl, CB_SHOWDROPDOWN, 1, 0);
    log_clear();
    SendMessageA(cbl, WM_KEYDOWN, VK_RETURN, 0);
    CHECK(count(80, CBN_SELENDOK) == 1 && count(80, CBN_SELCHANGE) == 0);
    /* F4 toggles it. */
    SendMessageA(cbl, WM_KEYDOWN, VK_F4, 0);
    CHECK(SendMessageA(cbl, CB_GETDROPPEDSTATE, 0, 0) == 1);
    SendMessageA(cbl, WM_KEYDOWN, VK_F4, 0);
    CHECK(SendMessageA(cbl, CB_GETDROPPEDSTATE, 0, 0) == 0);
    /* Closed, the arrow keys change the choice itself and say so. */
    log_clear();
    SendMessageA(cbl, WM_KEYDOWN, VK_DOWN, 0);
    CHECK(text_is(cbl, "blue") && count(80, CBN_SELCHANGE) == 1);
    SendMessageA(cbl, WM_CHAR, 'r', 0); /* type-ahead */
    CHECK(text_is(cbl, "red"));

    /* The mouse: a click on the box drops it; the list highlights what is under the
       mouse, and letting go over an item chooses it. */
    SendMessageA(cbl, WM_LBUTTONDOWN, MK_LBUTTON, MAKELP(30, 10));
    SendMessageA(cbl, WM_LBUTTONUP, 0, MAKELP(30, 10));
    CHECK(SendMessageA(cbl, CB_GETDROPPEDSTATE, 0, 0) == 1 && GetFocus() == cbl && GetCapture() == list);
    SendMessageA(list, WM_MOUSEMOVE, 0, MAKELP(10, 30)); /* the third row (12 pixels each, less the border) */
    CHECK(SendMessageA(list, LB_GETCURSEL, 0, 0) == 2);
    log_clear();
    SendMessageA(list, WM_LBUTTONDOWN, MK_LBUTTON, MAKELP(10, 30));
    SendMessageA(list, WM_LBUTTONUP, 0, MAKELP(10, 30));
    { UINT want[] = {CBN_SELENDOK, CBN_CLOSEUP, CBN_SELCHANGE}; CHECK(said(80, want, 3)); }
    CHECK(text_is(cbl, "blue") && !IsWindowVisible(list) && GetCapture() == 0);
    /* A click outside the list closes it and chooses nothing. */
    SendMessageA(cbl, CB_SHOWDROPDOWN, 1, 0);
    log_clear();
    SendMessageA(list, WM_LBUTTONDOWN, MK_LBUTTON, MAKELP(-5, -30));
    { UINT want[] = {CBN_SELENDCANCEL, CBN_CLOSEUP}; CHECK(said(80, want, 2)); }
    CHECK(!IsWindowVisible(list) && text_is(cbl, "blue"));
    /* Losing the focus while it is down closes it. */
    SendMessageA(cbl, CB_SHOWDROPDOWN, 1, 0);
    HWND other = child("STATIC", 0, 200, 4, 40, 12, 99, main);
    SetFocus(cbl);
    log_clear();
    SetFocus(other);
    CHECK(SendMessageA(cbl, CB_GETDROPPEDSTATE, 0, 0) == 0 && count(80, CBN_KILLFOCUS) == 1 && count(80, CBN_CLOSEUP) == 1);
    /* Destroying the combo box takes its list with it. */
    HWND lone = child("COMBOBOX", CBS_DROPDOWNLIST, 200, 30, 60, 60, 89, main);
    CHECK(lone && SendMessageA(lone, CB_ADDSTRING, 0, (LPARAM)"x") == 0);
    CHECK(DestroyWindow(lone));

    /* ---- CBS_DROPDOWN ---- */
    HWND cbe = child("COMBOBOX", CBS_DROPDOWN | WS_VSCROLL | WS_TABSTOP, 4, 40, 120, 100, 81, main);
    CHECK(cbe);
    HWND edit = GetDlgItem(cbe, 0x3E9);
    CHECK(edit && GetParent(edit) == cbe && GetClassNameA(edit, buf, sizeof buf) == 4);
    colors(cbe);
    SetFocus(cbe);
    CHECK(GetFocus() == edit); /* the focus goes to the edit control */
    log_clear();
    SendMessageA(edit, WM_CHAR, 'h', 0);
    SendMessageA(edit, WM_CHAR, 'i', 0);
    { UINT want[] = {CBN_EDITUPDATE, CBN_EDITCHANGE, CBN_EDITUPDATE, CBN_EDITCHANGE}; CHECK(said(81, want, 4)); }
    CHECK(text_is(cbe, "hi") && text_is(edit, "hi") && GetWindowTextLengthA(cbe) == 2); /* the combo's text is the edit control's */
    CHECK(SetWindowTextA(cbe, "abc") && text_is(edit, "abc"));
    /* Choosing puts the item's text in the edit control, without the user having typed it. */
    log_clear();
    CHECK(SendMessageA(cbe, CB_SETCURSEL, 1, 0) == 1 && text_is(cbe, "green"));
    CHECK(count(81, CBN_EDITCHANGE) == 0 && count(81, CBN_EDITUPDATE) == 0);
    unsigned s = 9, e = 9;
    SendMessageA(edit, EM_GETSEL, (WPARAM)&s, (LPARAM)&e);
    CHECK(s == 0 && e == 5); /* all selected */
    CHECK(SendMessageA(cbe, CB_SETEDITSEL, 0, MAKELP(1, 3)) != CB_ERR);
    SendMessageA(cbe, CB_GETEDITSEL, (WPARAM)&s, (LPARAM)&e);
    CHECK(s == 1 && e == 3);
    SendMessageA(cbe, CB_LIMITTEXT, 3, 0);
    SetWindowTextA(cbe, "");
    SendMessageA(edit, WM_CHAR, '1', 0);
    SendMessageA(edit, WM_CHAR, '2', 0);
    SendMessageA(edit, WM_CHAR, '3', 0);
    SendMessageA(edit, WM_CHAR, '4', 0);
    CHECK(text_is(cbe, "123"));
    CHECK(SendMessageA(cbe, CB_SETCURSEL, (WPARAM)-1, 0) == CB_ERR && text_is(cbe, "")); /* clearing empties the edit control */
    /* Keys the edit control passes on move through the list. */
    log_clear();
    SendMessageA(edit, WM_KEYDOWN, VK_DOWN, 0);
    CHECK(text_is(cbe, "red") && count(81, CBN_SELCHANGE) == 1);
    SendMessageA(edit, WM_KEYDOWN, VK_F4, 0);
    CHECK(SendMessageA(cbe, CB_GETDROPPEDSTATE, 0, 0) == 1);
    CHECK(SendMessageA(edit, WM_GETDLGCODE, 0, 0) == (0x89 | 0x4)); /* its own, and every key while dropped */
    SendMessageA(edit, WM_KEYDOWN, VK_ESCAPE, 0);
    CHECK(SendMessageA(cbe, CB_GETDROPPEDSTATE, 0, 0) == 0);
    /* Only the button drops it; the text belongs to the edit control. */
    SendMessageA(cbe, WM_LBUTTONDOWN, MK_LBUTTON, MAKELP(30, 10));
    CHECK(SendMessageA(cbe, CB_GETDROPPEDSTATE, 0, 0) == 0);
    SendMessageA(cbe, WM_LBUTTONDOWN, MK_LBUTTON, MAKELP(110, 10));
    CHECK(SendMessageA(cbe, CB_GETDROPPEDSTATE, 0, 0) == 1);
    SendMessageA(cbe, WM_LBUTTONDOWN, MK_LBUTTON, MAKELP(110, 10)); /* the button again: closes */
    CHECK(SendMessageA(cbe, CB_GETDROPPEDSTATE, 0, 0) == 0);

    /* ---- CBS_SIMPLE ---- */
    HWND cbs = child("COMBOBOX", CBS_SIMPLE, 4, 150, 120, 80, 82, main);
    CHECK(cbs && GetWindowRect(cbs, &r) && r.bottom - r.top == 80); /* it keeps its whole height */
    HWND sl = GetDlgItem(cbs, 0x3E8), se = GetDlgItem(cbs, 0x3E9);
    CHECK(sl && se && GetParent(sl) == cbs && IsWindowVisible(sl));
    colors(cbs);
    log_clear();
    SendMessageA(sl, WM_LBUTTONDOWN, MK_LBUTTON, MAKELP(10, 13)); /* the second item */
    SendMessageA(sl, WM_LBUTTONUP, 0, MAKELP(10, 13));
    CHECK(text_is(cbs, "green") && text_is(se, "green") && count(82, CBN_SELCHANGE) == 1);
    CHECK(SendMessageA(cbs, CB_SHOWDROPDOWN, 1, 0) == 1 && SendMessageA(cbs, CB_GETDROPPEDSTATE, 0, 0) == 0); /* always showing */

    /* ---- sorting, and a caller of the other encoding ---- */
    HWND cbo = child("COMBOBOX", CBS_DROPDOWNLIST | CBS_SORT, 200, 60, 100, 60, 83, main);
    SendMessageA(cbo, CB_ADDSTRING, 0, (LPARAM)"pear");
    SendMessageA(cbo, CB_ADDSTRING, 0, (LPARAM)"Apple");
    SendMessageA(cbo, CB_ADDSTRING, 0, (LPARAM)"fig");
    CHECK(item_is(cbo, 0, "Apple") && item_is(cbo, 1, "fig") && item_is(cbo, 2, "pear"));
    static const unsigned short cls[] = {'C', 'O', 'M', 'B', 'O', 'B', 'O', 'X', 0};
    static const unsigned short empty[] = {0};
    static const unsigned short word[] = {'h', 0xE9, 'l', 'l', 'o', 0};
    HWND wide = CreateWindowExW(0, cls, empty, WS_CHILD | WS_VISIBLE | CBS_DROPDOWNLIST, 200, 100, 100, 60, main, (HANDLE)84, 0, 0);
    unsigned short wbuf[16];
    CHECK(wide && SendMessageA(wide, CB_ADDSTRING, 0, (LPARAM)"abc") == 0 && SendMessageW(wide, CB_ADDSTRING, 0, (LPARAM)word) == 1);
    CHECK(SendMessageW(wide, CB_GETLBTEXT, 0, (LPARAM)wbuf) == 3 && wbuf[0] == 'a' && wbuf[3] == 0);
    char narrow[16];
    CHECK(SendMessageA(wide, CB_GETLBTEXT, 1, (LPARAM)narrow) == 5 && (unsigned char)narrow[1] == 0xE9);
    SendMessageW(wide, CB_SETCURSEL, 1, 0);
    CHECK(GetWindowTextW(wide, wbuf, 16) == 5 && wbuf[1] == 0xE9);
    /* A combo box has to say what kind it is. */
    CHECK(CreateWindowExA(0, "COMBOBOX", "", WS_CHILD | WS_VISIBLE, 0, 0, 50, 50, main, (HANDLE)85, 0, 0) == 0);

    pump();

    /* ---- a dialog with two combo boxes, tabbed through ---- */
    log_clear();
    HWND dlg = CreateDialogParamA(0, TEMPLATE(600), main, dlgproc, 0);
    CHECK(dlg);
    HWND first = GetDlgItem(dlg, 701), c1 = GetDlgItem(dlg, 702), c2 = GetDlgItem(dlg, 703), ok = GetDlgItem(dlg, 704);
    CHECK(first && c1 && c2 && ok);
    CHECK(GetFocus() == first);
    SendDlgItemMessageA(dlg, 702, CB_ADDSTRING, 0, (LPARAM)"one");
    SendDlgItemMessageA(dlg, 703, CB_ADDSTRING, 0, (LPARAM)"two");
    /* The template's height is the height with the list; the window is the box. */
    CHECK(GetWindowRect(c1, &r) && r.bottom - r.top == 20 && SendMessageA(c1, CB_GETDROPPEDCONTROLRECT, 0, (LPARAM)&r) && r.bottom - r.top == 100);
    { MSG m = {first, WM_KEYDOWN, VK_TAB, 0, 0, {0, 0}}; CHECK(IsDialogMessageA(dlg, &m)); }
    CHECK(GetFocus() == c1); /* a list combo box takes the focus itself */
    { MSG m = {c1, WM_KEYDOWN, VK_TAB, 0, 0, {0, 0}}; CHECK(IsDialogMessageA(dlg, &m)); }
    CHECK(GetFocus() == GetDlgItem(c2, 0x3E9)); /* an editable one passes it to its edit control */
    /* And from inside it, Tab goes on to the next control of the dialog, not back to the first. */
    { MSG m = {GetFocus(), WM_KEYDOWN, VK_TAB, 0, 0, {0, 0}}; CHECK(IsDialogMessageA(dlg, &m)); }
    CHECK(GetFocus() == first || GetFocus() == ok);
    CHECK(GetNextDlgTabItem(dlg, GetDlgItem(c2, 0x3E9), 0) != c2); /* not the combo box it is in */
    CHECK(DestroyWindow(dlg));
    pump();

    ExitProcess(first_failed);
    return 0xFFFF;
}
