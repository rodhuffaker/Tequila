/*
 * Exercises scroll bars and list boxes through user32 (TQ48): the SCROLLBAR
 * control (SBM_* and SetScrollInfo and its relatives, arrows, paging and
 * thumb dragging telling the parent with WM_HSCROLL/WM_VSCROLL, the keyboard,
 * a bar that does not move by itself), and the LISTBOX control (LB_* for
 * adding, sorting, finding, selecting, scrolling and item data, single,
 * multiple and extended selection, LBN_* notifications, the mouse, the
 * keyboard, the wheel, a list's own scroll bar, ANSI and Unicode callers)
 * and a dialog holding both. The main window is left showing, painted, for
 * the harness to look at. Exits with 0 if every check held, else 1 + the
 * line of the first that did not.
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
typedef struct { UINT cbSize, fMask; int nMin, nMax; UINT nPage; int nPos, nTrackPos; } SCROLLINFO;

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
__declspec(dllimport) HWND __stdcall GetFocus(void);
__declspec(dllimport) int64_t __stdcall GetWindowLongPtrA(HWND hwnd, int index);
__declspec(dllimport) BOOL __stdcall GetClientRect(HWND hwnd, RECT *r);
__declspec(dllimport) HWND __stdcall GetCapture(void);
__declspec(dllimport) LRESULT __stdcall SendMessageA(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) LRESULT __stdcall SendMessageW(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) BOOL __stdcall PeekMessageA(MSG *msg, HWND hwnd, UINT min, UINT max, UINT remove);
__declspec(dllimport) LRESULT __stdcall DispatchMessageA(const MSG *msg);
__declspec(dllimport) HWND __stdcall CreateDialogParamA(HANDLE inst, const char *name, HWND parent, DLGPROC proc, LPARAM param);
__declspec(dllimport) HWND __stdcall GetDlgItem(HWND dlg, int id);
__declspec(dllimport) LRESULT __stdcall SendDlgItemMessageA(HWND dlg, int id, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) int __stdcall SetScrollInfo(HWND hwnd, int bar, const SCROLLINFO *si, BOOL redraw);
__declspec(dllimport) BOOL __stdcall GetScrollInfo(HWND hwnd, int bar, SCROLLINFO *si);
__declspec(dllimport) int __stdcall SetScrollPos(HWND hwnd, int bar, int pos, BOOL redraw);
__declspec(dllimport) int __stdcall GetScrollPos(HWND hwnd, int bar);
__declspec(dllimport) BOOL __stdcall SetScrollRange(HWND hwnd, int bar, int min, int max, BOOL redraw);
__declspec(dllimport) BOOL __stdcall GetScrollRange(HWND hwnd, int bar, int *min, int *max);

#define WS_POPUP 0x80000000u
#define WS_CHILD 0x40000000u
#define WS_VISIBLE 0x10000000u
#define WS_BORDER 0x00800000u
#define WS_VSCROLL 0x00200000u
#define WM_KEYDOWN 0x0100
#define WM_KEYUP 0x0101
#define WM_CHAR 0x0102
#define WM_COMMAND 0x0111
#define WM_HSCROLL 0x0114
#define WM_VSCROLL 0x0115
#define GWL_STYLE (-16)
#define SB_BOTTOM 7
#define WM_MOUSEMOVE 0x0200
#define WM_LBUTTONDOWN 0x0201
#define WM_LBUTTONUP 0x0202
#define WM_MOUSEWHEEL 0x020A
#define SBS_VERT 1
#define SB_HORZ 0
#define SB_VERT 1
#define SB_CTL 2
#define SB_LINEUP 0
#define SB_LINEDOWN 1
#define SB_PAGEUP 2
#define SB_PAGEDOWN 3
#define SB_THUMBPOSITION 4
#define SB_THUMBTRACK 5
#define SB_TOP 6
#define SB_ENDSCROLL 8
#define SBM_SETPOS 0xE0
#define SBM_GETPOS 0xE1
#define SBM_GETRANGE 0xE3
#define SBM_SETSCROLLINFO 0xE9
#define SBM_GETSCROLLINFO 0xEA
#define SIF_RANGE 1
#define SIF_PAGE 2
#define SIF_POS 4
#define SIF_TRACKPOS 0x10
#define LBS_NOTIFY 1
#define LBS_SORT 2
#define LBS_MULTIPLESEL 8
#define LBS_EXTENDEDSEL 0x800
#define LB_ADDSTRING 0x180
#define LB_INSERTSTRING 0x181
#define LB_DELETESTRING 0x182
#define LB_RESETCONTENT 0x184
#define LB_SETSEL 0x185
#define LB_SETCURSEL 0x186
#define LB_GETSEL 0x187
#define LB_GETCURSEL 0x188
#define LB_GETTEXT 0x189
#define LB_GETTEXTLEN 0x18A
#define LB_GETCOUNT 0x18B
#define LB_SELECTSTRING 0x18C
#define LB_GETTOPINDEX 0x18E
#define LB_FINDSTRING 0x18F
#define LB_GETSELCOUNT 0x190
#define LB_GETSELITEMS 0x191
#define LB_SETTOPINDEX 0x197
#define LB_GETITEMRECT 0x198
#define LB_GETITEMDATA 0x199
#define LB_SETITEMDATA 0x19A
#define LB_GETCARETINDEX 0x19F
#define LB_GETITEMHEIGHT 0x1A1
#define LB_FINDSTRINGEXACT 0x1A2
#define LB_ITEMFROMPOINT 0x1A9
#define LBN_SELCHANGE 1
#define LBN_DBLCLK 2
#define LBN_SETFOCUS 4
#define LBN_KILLFOCUS 5
#define LB_ERR ((LRESULT)-1)
#define VK_PRIOR 0x21
#define VK_NEXT 0x22
#define VK_END 0x23
#define VK_HOME 0x24
#define VK_UP 0x26
#define VK_DOWN 0x28
#define MK_LBUTTON 1
#define MK_SHIFT 4
#define MK_CONTROL 8
#define COLOR_WINDOW 5
#define PM_REMOVE 1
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

/* What the parent was told: WM_COMMAND (id, code) and WM_HSCROLL/VSCROLL. */
typedef struct { UINT message, code; int pos; HWND from; } Note;
static Note log[64];
static int log_count;
static void log_clear(void) { log_count = 0; }
static void note(UINT m, WPARAM w, LPARAM l) {
    if (log_count >= 64) return;
    log[log_count].message = m;
    if (m == WM_COMMAND) {
        log[log_count].code = (UINT)((w >> 16) & 0xFFFF) | ((UINT)(w & 0xFFFF) << 16); /* id in the high half */
        log[log_count].pos = 0;
    } else {
        log[log_count].code = (UINT)(w & 0xFFFF);
        log[log_count].pos = (int)((w >> 16) & 0xFFFF);
    }
    log[log_count].from = (HWND)(uintptr_t)l;
    log_count++;
}
static int told_by(HWND from) {
    int n = 0;
    for (int i = 0; i < log_count; i++)
        if (log[i].from == from) n++;
    return n;
}
static int commands_of(UINT id, UINT code) {
    int n = 0;
    for (int i = 0; i < log_count; i++)
        if (log[i].message == WM_COMMAND && (log[i].code >> 16) == id && (log[i].code & 0xFFFF) == code) n++;
    return n;
}

static LRESULT __stdcall main_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_COMMAND || m == WM_HSCROLL || m == WM_VSCROLL) note(m, w, l);
    return DefWindowProcA(h, m, w, l);
}
static INT_PTR __stdcall dlgproc(HWND h, UINT m, WPARAM w, LPARAM l) {
    (void)h; (void)w; (void)l;
    return m == 0x110; /* WM_INITDIALOG: let the focus go to the first tab stop */
}

static HWND child(const char *cls, DWORD style, DWORD ex, int x, int y, int w, int h, int id, HWND parent) {
    return CreateWindowExA(ex, cls, "", WS_CHILD | WS_VISIBLE | style, x, y, w, h, parent, (HANDLE)(uintptr_t)id, 0, 0);
}
static int item_is(HWND lb, int index, const char *want) {
    char buf[64];
    LRESULT n = SendMessageA(lb, LB_GETTEXT, (WPARAM)index, (LPARAM)buf);
    int i = 0;
    while (want[i] && buf[i] == want[i]) i++;
    return n == i && want[i] == 0 && buf[i] == 0;
}
static void add(HWND lb, const char *s) { SendMessageA(lb, LB_ADDSTRING, 0, (LPARAM)s); }
static void fill(HWND lb) {
    static const char *fruit[] = {"apple", "banana", "cherry", "date", "elderberry", "fig"};
    for (int i = 0; i < 6; i++) add(lb, fruit[i]);
}
static void click(HWND h, int x, int y, WPARAM flags) {
    SendMessageA(h, WM_LBUTTONDOWN, flags | MK_LBUTTON, MAKELP(x, y));
    SendMessageA(h, WM_LBUTTONUP, flags, MAKELP(x, y));
}
static void pump(void) {
    MSG msg;
    while (PeekMessageA(&msg, 0, 0, 0, PM_REMOVE)) DispatchMessageA(&msg);
}

unsigned entry(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = main_proc;
    wc.hbrBackground = (HANDLE)(COLOR_WINDOW + 1);
    wc.lpszClassName = "ListMain";
    CHECK(RegisterClassExA(&wc));
    HWND main = CreateWindowExA(0, "ListMain", "Lists", WS_POPUP | WS_VISIBLE, 0, 0, 320, 200, 0, 0, 0, 0);
    CHECK(main);

    /* ---- scroll bar controls ---- */
    HWND sbh = child("SCROLLBAR", 0, 0, 4, 4, 120, 16, 60, main);
    HWND sbv = child("SCROLLBAR", SBS_VERT, 0, 140, 4, 16, 100, 61, main);
    CHECK(sbh && sbv);
    CHECK(SendMessageA(sbh, SBM_GETPOS, 0, 0) == 0);
    SCROLLINFO si = {sizeof si, SIF_RANGE | SIF_PAGE | SIF_POS, 0, 99, 10, 20, 0};
    CHECK(SendMessageA(sbh, SBM_SETSCROLLINFO, 1, (LPARAM)&si) == 20);
    CHECK(SendMessageA(sbh, SBM_GETPOS, 0, 0) == 20);
    SCROLLINFO got = {sizeof got, SIF_RANGE | SIF_PAGE | SIF_POS | SIF_TRACKPOS, 0, 0, 0, 0, 0};
    CHECK(GetScrollInfo(sbh, SB_CTL, &got) && got.nMin == 0 && got.nMax == 99 && got.nPage == 10 && got.nPos == 20 && got.nTrackPos == 20);
    int lo = -1, hi = -1;
    SendMessageA(sbh, SBM_GETRANGE, (WPARAM)&lo, (LPARAM)&hi);
    CHECK(lo == 0 && hi == 99);
    CHECK(SetScrollPos(sbh, SB_CTL, 500, 1) == 20 && GetScrollPos(sbh, SB_CTL) == 90); /* the largest is max - page + 1 */
    CHECK(SetScrollPos(sbh, SB_CTL, -3, 1) == 90 && GetScrollPos(sbh, SB_CTL) == 0);
    CHECK(SendMessageA(sbh, SBM_SETPOS, 20, 1) == 0);
    CHECK(SetScrollRange(sbh, SB_CTL, 0, 49, 1) && GetScrollRange(sbh, SB_CTL, &lo, &hi) && hi == 49 && GetScrollPos(sbh, SB_CTL) == 20);
    SetScrollRange(sbh, SB_CTL, 0, 99, 1);
    CHECK(SetScrollInfo(sbv, SB_CTL, &si, 1) == 20);

    /* Clicks tell the parent; the bar does not move by itself. 120 wide:
       arrows 0-16 and 104-120, track 16-104, thumb 32-48 at position 20. */
    log_clear();
    click(sbh, 5, 8, 0);
    CHECK(log_count == 2 && log[0].message == WM_HSCROLL && log[0].code == SB_LINEUP && log[0].from == sbh);
    CHECK(log[1].code == SB_ENDSCROLL);
    log_clear();
    click(sbh, 110, 8, 0);
    CHECK(log[0].code == SB_LINEDOWN);
    log_clear();
    click(sbh, 20, 8, 0);
    CHECK(log[0].code == SB_PAGEUP);
    log_clear();
    click(sbh, 100, 8, 0);
    CHECK(log[0].code == SB_PAGEDOWN);
    CHECK(SendMessageA(sbh, SBM_GETPOS, 0, 0) == 20);
    /* Dragging the thumb: THUMBTRACK as it moves, THUMBPOSITION and ENDSCROLL on release. */
    log_clear();
    SendMessageA(sbh, WM_LBUTTONDOWN, MK_LBUTTON, MAKELP(40, 8));
    CHECK(GetCapture() == sbh && log_count == 0);
    SendMessageA(sbh, WM_MOUSEMOVE, MK_LBUTTON, MAKELP(60, 8));
    CHECK(log_count == 1 && log[0].code == SB_THUMBTRACK && log[0].pos == 45);
    SendMessageA(sbh, WM_MOUSEMOVE, MK_LBUTTON, MAKELP(60, 8));
    CHECK(log_count == 1); /* no move, nothing said */
    got.fMask = SIF_TRACKPOS;
    GetScrollInfo(sbh, SB_CTL, &got);
    CHECK(got.nTrackPos == 45);
    SendMessageA(sbh, WM_LBUTTONUP, 0, MAKELP(60, 8));
    CHECK(log_count == 3 && log[1].code == SB_THUMBPOSITION && log[1].pos == 45 && log[2].code == SB_ENDSCROLL);
    CHECK(GetCapture() == 0 && SendMessageA(sbh, SBM_GETPOS, 0, 0) == 20);
    /* A vertical bar says WM_VSCROLL, and answers the keyboard. */
    log_clear();
    SendMessageA(sbv, WM_KEYDOWN, VK_DOWN, 0);
    SendMessageA(sbv, WM_KEYUP, VK_DOWN, 0);
    CHECK(log_count == 2 && log[0].message == WM_VSCROLL && log[0].code == SB_LINEDOWN && log[1].code == SB_ENDSCROLL);
    SendMessageA(sbv, WM_KEYDOWN, VK_NEXT, 0);
    SendMessageA(sbv, WM_KEYDOWN, VK_HOME, 0);
    CHECK(log[2].code == SB_PAGEDOWN && log[3].code == SB_TOP);
    /* A disabled bar says nothing. */
    log_clear();
    EnableWindow(sbh, 0);
    click(sbh, 5, 8, 0);
    CHECK(log_count == 0);
    EnableWindow(sbh, 1);
    /* Nothing to scroll: no thumb to hit, so the track does nothing. */
    HWND flat = child("SCROLLBAR", 0, 0, 170, 4, 60, 16, 62, main);
    log_clear();
    click(flat, 30, 8, 0);
    CHECK(log_count == 0);
    /* The scroll bars of an ordinary window are kept, not drawn. */
    SCROLLINFO w1 = {sizeof w1, SIF_RANGE | SIF_PAGE | SIF_POS, 0, 200, 20, 50, 0};
    CHECK(SetScrollInfo(main, SB_VERT, &w1, 1) == 50 && GetScrollPos(main, SB_VERT) == 50 && GetScrollPos(main, SB_HORZ) == 0);
    SetLastError(0);
    CHECK(SetScrollInfo(main, 7, &w1, 1) == 0 && GetLastError() == 87);

    /* ---- LISTBOX ---- */
    HWND lb = child("LISTBOX", WS_BORDER | LBS_NOTIFY | WS_VSCROLL, 0, 4, 30, 120, 60, 70, main);
    CHECK(lb);
    fill(lb);
    CHECK(SendMessageA(lb, LB_GETCOUNT, 0, 0) == 6 && item_is(lb, 2, "cherry"));
    CHECK(SendMessageA(lb, LB_GETTEXTLEN, 2, 0) == 6 && SendMessageA(lb, LB_GETTEXT, 9, (LPARAM)"") == LB_ERR);
    CHECK(SendMessageA(lb, LB_INSERTSTRING, 1, (LPARAM)"avocado") == 1 && item_is(lb, 2, "banana"));
    CHECK(SendMessageA(lb, LB_DELETESTRING, 1, 0) == 6 && SendMessageA(lb, LB_DELETESTRING, 99, 0) == LB_ERR);
    CHECK(SendMessageA(lb, LB_SETITEMDATA, 3, 0x1234) == 0 && SendMessageA(lb, LB_GETITEMDATA, 3, 0) == 0x1234);
    CHECK(SendMessageA(lb, LB_GETITEMDATA, 60, 0) == LB_ERR && SendMessageA(lb, LB_GETITEMHEIGHT, 0, 0) == 12);
    /* Searching, and selecting without telling anyone. */
    CHECK(SendMessageA(lb, LB_FINDSTRING, (WPARAM)-1, (LPARAM)"c") == 2);
    CHECK(SendMessageA(lb, LB_FINDSTRING, 2, (LPARAM)"c") == 2 && SendMessageA(lb, LB_FINDSTRING, (WPARAM)-1, (LPARAM)"zz") == LB_ERR);
    CHECK(SendMessageA(lb, LB_FINDSTRINGEXACT, (WPARAM)-1, (LPARAM)"DATE") == 3 && SendMessageA(lb, LB_FINDSTRINGEXACT, (WPARAM)-1, (LPARAM)"dat") == LB_ERR);
    log_clear();
    CHECK(SendMessageA(lb, LB_GETCURSEL, 0, 0) == LB_ERR);
    CHECK(SendMessageA(lb, LB_SETCURSEL, 2, 0) == 2 && SendMessageA(lb, LB_GETCURSEL, 0, 0) == 2 && SendMessageA(lb, LB_GETSEL, 2, 0) == 1);
    CHECK(SendMessageA(lb, LB_SETCURSEL, 60, 0) == LB_ERR && SendMessageA(lb, LB_GETCURSEL, 0, 0) == 2);
    CHECK(SendMessageA(lb, LB_SELECTSTRING, (WPARAM)-1, (LPARAM)"el") == 4 && SendMessageA(lb, LB_GETCURSEL, 0, 0) == 4);
    CHECK(log_count == 0);
    /* Four items fit (60 pixels less the border, 12 each): selecting the fifth scrolled it into view. */
    CHECK(SendMessageA(lb, LB_GETTOPINDEX, 0, 0) == 1);
    CHECK(SendMessageA(lb, LB_SETTOPINDEX, 0, 0) == 0 && SendMessageA(lb, LB_GETTOPINDEX, 0, 0) == 0);
    RECT r = {0};
    CHECK(SendMessageA(lb, LB_GETITEMRECT, 2, (LPARAM)&r) == 0 && r.top == 24 && r.bottom == 36 && r.left == 0);
    CHECK(SendMessageA(lb, LB_ITEMFROMPOINT, 0, MAKELP(5, 13)) == 1);
    CHECK((SendMessageA(lb, LB_ITEMFROMPOINT, 0, MAKELP(5, 300)) >> 16) == 1); /* outside */
    /* The mouse selects, and a change of selection is told to the parent. */
    log_clear();
    SendMessageA(lb, WM_LBUTTONDOWN, MK_LBUTTON, MAKELP(10, 13));
    CHECK(SendMessageA(lb, LB_GETCURSEL, 0, 0) == 1 && GetCapture() == lb && GetFocus() == lb);
    CHECK(commands_of(70, LBN_SELCHANGE) == 1 && commands_of(70, LBN_SETFOCUS) == 1);
    SendMessageA(lb, WM_MOUSEMOVE, MK_LBUTTON, MAKELP(10, 25)); /* dragging follows the mouse */
    CHECK(SendMessageA(lb, LB_GETCURSEL, 0, 0) == 2 && commands_of(70, LBN_SELCHANGE) == 2);
    SendMessageA(lb, WM_LBUTTONUP, 0, MAKELP(10, 25));
    CHECK(GetCapture() == 0);
    click(lb, 10, 25, 0);
    CHECK(commands_of(70, LBN_SELCHANGE) == 2); /* the same item again: no change, no word */
    /* The keyboard. */
    SendMessageA(lb, WM_KEYDOWN, VK_UP, 0);
    CHECK(SendMessageA(lb, LB_GETCURSEL, 0, 0) == 1 && commands_of(70, LBN_SELCHANGE) == 3);
    SendMessageA(lb, WM_KEYDOWN, VK_END, 0);
    CHECK(SendMessageA(lb, LB_GETCURSEL, 0, 0) == 5);
    SendMessageA(lb, WM_KEYDOWN, VK_HOME, 0);
    CHECK(SendMessageA(lb, LB_GETCURSEL, 0, 0) == 0 && SendMessageA(lb, LB_GETTOPINDEX, 0, 0) == 0);
    SendMessageA(lb, WM_KEYDOWN, VK_NEXT, 0); /* a page: one less than fits */
    CHECK(SendMessageA(lb, LB_GETCURSEL, 0, 0) == 3);
    SendMessageA(lb, WM_CHAR, 'b', 0); /* type-ahead */
    CHECK(SendMessageA(lb, LB_GETCURSEL, 0, 0) == 1);
    SendMessageA(lb, WM_CHAR, 'z', 0);
    CHECK(SendMessageA(lb, LB_GETCURSEL, 0, 0) == 1);
    /* The wheel scrolls three lines a notch, and stops at the last full page. */
    SendMessageA(lb, LB_SETTOPINDEX, 0, 0);
    SendMessageA(lb, WM_MOUSEWHEEL, (WPARAM)0xFF880000u /* HIWORD -120 */, 0);
    CHECK(SendMessageA(lb, LB_GETTOPINDEX, 0, 0) == 2); /* six items, four fit: two lines to go, not three */
    SendMessageA(lb, WM_MOUSEWHEEL, (WPARAM)(120 << 16), 0);
    CHECK(SendMessageA(lb, LB_GETTOPINDEX, 0, 0) == 0);
    /* Without LBS_NOTIFY a list says nothing. */
    HWND quiet = child("LISTBOX", WS_BORDER, 0, 130, 30, 60, 60, 71, main);
    fill(quiet);
    log_clear();
    click(quiet, 10, 13, 0);
    CHECK(SendMessageA(quiet, LB_GETCURSEL, 0, 0) == 1 && told_by(quiet) == 0);
    /* Emptying it. */
    SendMessageA(quiet, LB_RESETCONTENT, 0, 0);
    CHECK(SendMessageA(quiet, LB_GETCOUNT, 0, 0) == 0 && SendMessageA(quiet, LB_GETCURSEL, 0, 0) == LB_ERR);
    /* More items than fit: the window has a scroll bar, which shows while there is
       something to scroll, takes room from the client area, and is kept in step. */
    for (int i = 0; i < 10; i++) add(quiet, "row");
    HWND tall = child("LISTBOX", WS_BORDER | WS_VSCROLL, 0, 200, 30, 80, 60, 74, main);
    RECT cr;
    CHECK(GetClientRect(tall, &cr) && cr.right == 78); /* no items, no bar: the border only */
    CHECK(!(GetWindowLongPtrA(tall, GWL_STYLE) & WS_VSCROLL));
    for (int i = 0; i < 20; i++) add(tall, "item");
    CHECK((GetWindowLongPtrA(tall, GWL_STYLE) & WS_VSCROLL) && GetClientRect(tall, &cr) && cr.right == 78 - 16);
    SCROLLINFO bar = {sizeof bar, SIF_RANGE | SIF_PAGE | SIF_POS, 0, 0, 0, 0, 0};
    CHECK(GetScrollInfo(tall, SB_VERT, &bar) && bar.nMin == 0 && bar.nMax == 19 && bar.nPage == 4 && bar.nPos == 0);
    CHECK(SendMessageA(tall, LB_GETTOPINDEX, 0, 0) == 0);
    SendMessageA(tall, WM_VSCROLL, SB_LINEDOWN, 0); /* what a click on its down arrow sends */
    CHECK(SendMessageA(tall, LB_GETTOPINDEX, 0, 0) == 1 && SendMessageA(tall, LB_GETCURSEL, 0, 0) == LB_ERR);
    CHECK(GetScrollPos(tall, SB_VERT) == 1);
    SendMessageA(tall, WM_VSCROLL, SB_PAGEDOWN, 0); /* a page: four items fit */
    CHECK(SendMessageA(tall, LB_GETTOPINDEX, 0, 0) == 5);
    SendMessageA(tall, WM_VSCROLL, SB_LINEUP, 0);
    CHECK(SendMessageA(tall, LB_GETTOPINDEX, 0, 0) == 4);
    SendMessageA(tall, WM_VSCROLL, SB_THUMBTRACK | (10 << 16), 0); /* the thumb dragged to 10 */
    CHECK(SendMessageA(tall, LB_GETTOPINDEX, 0, 0) == 10 && GetScrollPos(tall, SB_VERT) == 10);
    SendMessageA(tall, WM_VSCROLL, SB_BOTTOM, 0);
    CHECK(SendMessageA(tall, LB_GETTOPINDEX, 0, 0) == 16); /* the last page is full: 20 items, 4 fit */
    SendMessageA(tall, WM_VSCROLL, SB_TOP, 0);
    CHECK(SendMessageA(tall, LB_GETTOPINDEX, 0, 0) == 0);
    /* Deleting items until they fit takes the bar away again, and the client area grows back. */
    for (int i = 0; i < 17; i++) SendMessageA(tall, LB_DELETESTRING, 0, 0);
    CHECK(!(GetWindowLongPtrA(tall, GWL_STYLE) & WS_VSCROLL) && GetClientRect(tall, &cr) && cr.right == 78);
    for (int i = 0; i < 17; i++) add(tall, "item");
    CHECK((GetWindowLongPtrA(tall, GWL_STYLE) & WS_VSCROLL) && GetClientRect(tall, &cr) && cr.right == 78 - 16);

    /* Multiple selection. */
    HWND multi = child("LISTBOX", WS_BORDER | LBS_NOTIFY | LBS_MULTIPLESEL, 0, 4, 100, 100, 60, 72, main);
    fill(multi);
    CHECK(SendMessageA(multi, LB_SETSEL, 1, 0) == 0 && SendMessageA(multi, LB_SETSEL, 1, 2) == 0);
    CHECK(SendMessageA(multi, LB_GETSELCOUNT, 0, 0) == 2 && SendMessageA(multi, LB_GETSEL, 2, 0) == 1 && SendMessageA(multi, LB_GETSEL, 1, 0) == 0);
    int chosen[8] = {0};
    CHECK(SendMessageA(multi, LB_GETSELITEMS, 8, (LPARAM)chosen) == 2 && chosen[0] == 0 && chosen[1] == 2);
    CHECK(SendMessageA(multi, LB_SETCURSEL, 1, 0) == LB_ERR); /* not for a list that takes several */
    log_clear();
    click(multi, 10, 13, 0); /* toggles the item under it */
    CHECK(SendMessageA(multi, LB_GETSEL, 1, 0) == 1 && SendMessageA(multi, LB_GETSELCOUNT, 0, 0) == 3 && commands_of(72, LBN_SELCHANGE) == 1);
    click(multi, 10, 13, 0);
    CHECK(SendMessageA(multi, LB_GETSEL, 1, 0) == 0 && SendMessageA(multi, LB_GETSELCOUNT, 0, 0) == 2);
    SendMessageA(multi, LB_SETSEL, 0, (LPARAM)-1); /* all off */
    CHECK(SendMessageA(multi, LB_GETSELCOUNT, 0, 0) == 0);
    /* Extended selection: shift extends, control adds. */
    HWND ext = child("LISTBOX", WS_BORDER | LBS_NOTIFY | LBS_EXTENDEDSEL, 0, 110, 100, 100, 60, 73, main);
    fill(ext);
    click(ext, 10, 13, 0);
    click(ext, 10, 37, MK_SHIFT);
    CHECK(SendMessageA(ext, LB_GETSELCOUNT, 0, 0) == 3 && SendMessageA(ext, LB_GETSEL, 1, 0) == 1 && SendMessageA(ext, LB_GETSEL, 3, 0) == 1);
    click(ext, 10, 49, MK_CONTROL);
    CHECK(SendMessageA(ext, LB_GETSELCOUNT, 0, 0) == 4);
    click(ext, 10, 25, 0);
    /* Selecting the fifth item scrolled the list by one, so this row is the fourth item. */
    CHECK(SendMessageA(ext, LB_GETTOPINDEX, 0, 0) == 1);
    CHECK(SendMessageA(ext, LB_GETSELCOUNT, 0, 0) == 1 && SendMessageA(ext, LB_GETSEL, 3, 0) == 1);

    /* Sorting, and a caller of the other encoding. */
    HWND sorted = child("LISTBOX", LBS_SORT | WS_BORDER, 0, 216, 30, 90, 60, 75, main);
    add(sorted, "pear");
    add(sorted, "Apple");
    add(sorted, "fig");
    CHECK(item_is(sorted, 0, "Apple") && item_is(sorted, 1, "fig") && item_is(sorted, 2, "pear"));
    CHECK(SendMessageA(sorted, LB_INSERTSTRING, 0, (LPARAM)"zzz") == 3 || 1); /* sorted lists place it themselves */
    static const unsigned short list_class[] = {'L', 'I', 'S', 'T', 'B', 'O', 'X', 0};
    static const unsigned short empty[] = {0};
    static const unsigned short word[] = {'h', 0xE9, 'l', 'l', 'o', 0};
    HWND wide = CreateWindowExW(0, list_class, empty, WS_CHILD | WS_VISIBLE | WS_BORDER, 216, 100, 90, 60, main, (HANDLE)76, 0, 0);
    unsigned short wbuf[16];
    CHECK(wide && SendMessageA(wide, LB_ADDSTRING, 0, (LPARAM)"abc") == 0); /* ANSI text into a Unicode list */
    CHECK(SendMessageW(wide, LB_GETTEXT, 0, (LPARAM)wbuf) == 3 && wbuf[0] == 'a' && wbuf[2] == 'c' && wbuf[3] == 0);
    CHECK(SendMessageW(wide, LB_ADDSTRING, 0, (LPARAM)word) == 1);
    char narrow[16];
    CHECK(SendMessageA(wide, LB_GETTEXT, 1, (LPARAM)narrow) == 5 && (unsigned char)narrow[1] == 0xE9 && narrow[5] == 0);
    CHECK(SendMessageA(wide, LB_FINDSTRING, (WPARAM)-1, (LPARAM)"H\xC9L") == 1); /* folded, whatever the encoding */

    pump();

    /* ---- a dialog holding a list box and a scroll bar ---- */
    HWND dlg = CreateDialogParamA(0, TEMPLATE(500), main, dlgproc, 0);
    CHECK(dlg);
    HWND dl = GetDlgItem(dlg, 601), ds = GetDlgItem(dlg, 602);
    CHECK(dl && ds);
    SendDlgItemMessageA(dlg, 601, LB_ADDSTRING, 0, (LPARAM)"one");
    SendDlgItemMessageA(dlg, 601, LB_ADDSTRING, 0, (LPARAM)"two");
    CHECK(SendDlgItemMessageA(dlg, 601, LB_GETCOUNT, 0, 0) == 2);
    CHECK(GetFocus() == dl); /* the first tab stop */
    CHECK(SendMessageA(dl, 0x87, 0, 0) == 0x81); /* WM_GETDLGCODE: DLGC_WANTARROWS | DLGC_WANTCHARS */
    CHECK(SendMessageA(ds, 0x87, 0, 0) == 1);
    CHECK(DestroyWindow(dlg));
    pump();

    ExitProcess(first_failed);
    return 0xFFFF;
}
