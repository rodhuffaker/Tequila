/*
 * The scroll bars of ordinary windows (TQ52): WS_VSCROLL and WS_HSCROLL take
 * room from the client area (GetClientRect, AdjustWindowRect), SetScrollInfo,
 * SetScrollPos, SetScrollRange and ShowScrollBar on SB_HORZ and SB_VERT show
 * and hide a bar as Windows does (nothing to scroll: hidden, unless
 * SIF_DISABLENOSCROLL; something to scroll: shown, even on a window made
 * without one) and the window gets WM_SIZE when its client area changes, a
 * child's bars leave its parent alone. With "host" on the command line it
 * then behaves as an ordinary scrolling program and waits for the harness to
 * use its bars with the mouse: it answers WM_VSCROLL and WM_HSCROLL the way
 * programs do (moving the position with SetScrollInfo) and shows the
 * positions in its title ("v=11 h=1"), until it is closed. Exits with 0 if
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
typedef unsigned short ATOM;
typedef LRESULT(__stdcall *WNDPROC)(HWND, UINT, WPARAM, LPARAM);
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
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);
__declspec(dllimport) const char *__stdcall GetCommandLineA(void);
__declspec(dllimport) ATOM __stdcall RegisterClassExA(const WNDCLASSEXA *wc);
__declspec(dllimport) HWND __stdcall CreateWindowExA(DWORD ex, const char *cls, const char *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) BOOL __stdcall DestroyWindow(HWND hwnd);
__declspec(dllimport) BOOL __stdcall SetWindowTextA(HWND hwnd, const char *text);
__declspec(dllimport) BOOL __stdcall GetClientRect(HWND hwnd, RECT *r);
__declspec(dllimport) BOOL __stdcall GetWindowRect(HWND hwnd, RECT *r);
__declspec(dllimport) BOOL __stdcall AdjustWindowRect(RECT *r, DWORD style, BOOL menu);
__declspec(dllimport) int64_t __stdcall GetWindowLongPtrA(HWND hwnd, int index);
__declspec(dllimport) BOOL __stdcall IsWindowVisible(HWND hwnd);
__declspec(dllimport) int __stdcall SetScrollInfo(HWND hwnd, int bar, const SCROLLINFO *si, BOOL redraw);
__declspec(dllimport) BOOL __stdcall GetScrollInfo(HWND hwnd, int bar, SCROLLINFO *si);
__declspec(dllimport) int __stdcall SetScrollPos(HWND hwnd, int bar, int pos, BOOL redraw);
__declspec(dllimport) int __stdcall GetScrollPos(HWND hwnd, int bar);
__declspec(dllimport) BOOL __stdcall SetScrollRange(HWND hwnd, int bar, int min, int max, BOOL redraw);
__declspec(dllimport) BOOL __stdcall ShowScrollBar(HWND hwnd, int bar, BOOL show);
__declspec(dllimport) BOOL __stdcall GetMessageA(MSG *msg, HWND hwnd, UINT min, UINT max);
__declspec(dllimport) BOOL __stdcall TranslateMessage(const MSG *msg);
__declspec(dllimport) LRESULT __stdcall DispatchMessageA(const MSG *msg);
__declspec(dllimport) void __stdcall PostQuitMessage(int code);

#define WS_POPUP 0x80000000u
#define WS_CHILD 0x40000000u
#define WS_VISIBLE 0x10000000u
#define WS_VSCROLL 0x00200000u
#define WS_HSCROLL 0x00100000u
#define WM_DESTROY 0x0002
#define WM_SIZE 0x0005
#define WM_HSCROLL 0x0114
#define WM_VSCROLL 0x0115
#define SB_HORZ 0
#define SB_VERT 1
#define SB_CTL 2
#define SB_BOTH 3
#define SB_LINEUP 0
#define SB_LINEDOWN 1
#define SB_PAGEUP 2
#define SB_PAGEDOWN 3
#define SB_THUMBPOSITION 4
#define SB_THUMBTRACK 5
#define SB_TOP 6
#define SB_BOTTOM 7
#define SIF_RANGE 1
#define SIF_PAGE 2
#define SIF_POS 4
#define SIF_DISABLENOSCROLL 8
#define GWL_STYLE (-16)
#define COLOR_WINDOW 5
#define ERROR_INVALID_WINDOW_HANDLE 1400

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

static int hosted(void) {
    const char *c = GetCommandLineA();
    for (; *c; c++)
        if (c[0] == 'h' && c[1] == 'o' && c[2] == 's' && c[3] == 't') return 1;
    return 0;
}

/* WM_SIZE as the window last saw it, and how many it has had. */
static int size_count, last_w, last_h;
/* In the host window: the scroll messages it has answered, and the title. */
static int scroll_seen;
static int host_mode;

static int has_bit(HWND h, DWORD bit) { return (GetWindowLongPtrA(h, GWL_STYLE) & bit) != 0; }
static int client_is(HWND h, int w, int hgt) {
    RECT r;
    return GetClientRect(h, &r) && r.right - r.left == w && r.bottom - r.top == hgt;
}
static void put_number(char *out, int *n, int v) {
    char tmp[12];
    int len = 0;
    if (v == 0) tmp[len++] = '0';
    while (v > 0) { tmp[len++] = (char)('0' + v % 10); v /= 10; }
    while (len) out[(*n)++] = tmp[--len];
}
static void retitle(HWND h) {
    char title[40];
    int n = 0;
    title[n++] = 'v'; title[n++] = '=';
    put_number(title, &n, GetScrollPos(h, SB_VERT));
    title[n++] = ' '; title[n++] = 'h'; title[n++] = '=';
    put_number(title, &n, GetScrollPos(h, SB_HORZ));
    title[n] = 0;
    SetWindowTextA(h, title);
}

static LRESULT __stdcall proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_SIZE) {
        size_count++;
        last_w = (int)(l & 0xFFFF);
        last_h = (int)((l >> 16) & 0xFFFF);
    } else if ((m == WM_VSCROLL || m == WM_HSCROLL) && host_mode) {
        int bar = m == WM_VSCROLL ? SB_VERT : SB_HORZ;
        int code = (int)(w & 0xFFFF), thumb = (int)((w >> 16) & 0xFFFF);
        SCROLLINFO si = {sizeof si, SIF_RANGE | SIF_PAGE | SIF_POS, 0, 0, 0, 0, 0};
        GetScrollInfo(h, bar, &si);
        int pos = si.nPos;
        switch (code) {
        case SB_LINEUP: pos -= 1; break;
        case SB_LINEDOWN: pos += 1; break;
        case SB_PAGEUP: pos -= (int)si.nPage; break;
        case SB_PAGEDOWN: pos += (int)si.nPage; break;
        case SB_THUMBTRACK: case SB_THUMBPOSITION: pos = thumb; break;
        case SB_TOP: pos = si.nMin; break;
        case SB_BOTTOM: pos = si.nMax; break;
        default: return 0; /* SB_ENDSCROLL: nothing to do */
        }
        si.fMask = SIF_POS;
        si.nPos = pos;
        SetScrollInfo(h, bar, &si, 1);
        scroll_seen++;
        retitle(h);
        return 0;
    } else if (m == WM_DESTROY && host_mode) {
        PostQuitMessage(0);
    }
    return DefWindowProcA(h, m, w, l);
}

static HWND make(const char *name, DWORD style, int w, int hgt, HWND parent) {
    return CreateWindowExA(0, "Bars", name, (parent ? WS_CHILD : WS_POPUP) | style, 0, 0, w, hgt, parent, 0, 0, 0);
}

unsigned entry(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = proc;
    wc.hbrBackground = (HANDLE)(COLOR_WINDOW + 1);
    wc.lpszClassName = "Bars";
    CHECK(RegisterClassExA(&wc));

    /* ---- bars take room from the client area ---- */
    HWND a = make("A", WS_VISIBLE | WS_VSCROLL | WS_HSCROLL, 200, 120, 0);
    CHECK(a && client_is(a, 200 - 16, 120 - 16));
    RECT r;
    CHECK(GetWindowRect(a, &r) && r.right - r.left == 200 && r.bottom - r.top == 120); /* the window is what was asked for */
    RECT want = {0, 0, 184, 104};
    CHECK(AdjustWindowRect(&want, WS_POPUP | WS_VSCROLL | WS_HSCROLL, 0) && want.right == 200 && want.bottom == 120);
    HWND plain = make("P", WS_VISIBLE, 200, 120, 0);
    CHECK(client_is(plain, 200, 120) && !has_bit(plain, WS_VSCROLL));

    /* ---- setting a range shows or hides ---- */
    SCROLLINFO si = {sizeof si, SIF_RANGE | SIF_PAGE | SIF_POS, 0, 99, 10, 5, 0};
    int sizes = size_count;
    CHECK(SetScrollInfo(a, SB_VERT, &si, 1) == 5 && GetScrollPos(a, SB_VERT) == 5);
    CHECK(has_bit(a, WS_VSCROLL) && size_count == sizes); /* still showing: the client area is as it was */
    SCROLLINFO got = {sizeof got, SIF_RANGE | SIF_PAGE | SIF_POS, 0, 0, 0, 0, 0};
    CHECK(GetScrollInfo(a, SB_VERT, &got) && got.nMin == 0 && got.nMax == 99 && got.nPage == 10 && got.nPos == 5);
    /* A page as big as the range: nothing to scroll, so the bar goes, the client area grows, and the window is told. */
    SCROLLINFO all = {sizeof all, SIF_RANGE | SIF_PAGE | SIF_POS, 0, 99, 100, 0, 0};
    CHECK(SetScrollInfo(a, SB_VERT, &all, 1) == 0);
    CHECK(!has_bit(a, WS_VSCROLL) && client_is(a, 200, 120 - 16));
    CHECK(size_count == sizes + 1 && last_w == 200 && last_h == 104);
    /* ...unless it is asked to stay, disabled. */
    all.fMask |= SIF_DISABLENOSCROLL;
    SetScrollInfo(a, SB_VERT, &all, 1);
    CHECK(has_bit(a, WS_VSCROLL) && client_is(a, 200 - 16, 120 - 16) && last_w == 200 - 16);
    /* Something to scroll again: it stays. A position is clamped to what the page allows. */
    si.nPos = 500;
    CHECK(SetScrollInfo(a, SB_VERT, &si, 1) == 90 && GetScrollPos(a, SB_VERT) == 90);
    CHECK(SetScrollPos(a, SB_VERT, 20, 1) == 90 && GetScrollPos(a, SB_VERT) == 20 && has_bit(a, WS_VSCROLL));
    CHECK(SetScrollRange(a, SB_VERT, 0, 0, 1) && !has_bit(a, WS_VSCROLL)); /* a range of nothing hides it */

    /* ---- a window made without one gets one when it has something to scroll ---- */
    HWND b = make("B", WS_VISIBLE, 100, 80, 0);
    sizes = size_count;
    SCROLLINFO hs = {sizeof hs, SIF_RANGE | SIF_PAGE | SIF_POS, 0, 99, 10, 0, 0};
    CHECK(SetScrollInfo(b, SB_HORZ, &hs, 1) == 0);
    CHECK(has_bit(b, WS_HSCROLL) && client_is(b, 100, 80 - 16) && size_count == sizes + 1 && last_h == 64);
    CHECK(!has_bit(b, WS_VSCROLL) && GetScrollPos(b, SB_VERT) == 0);
    CHECK(SetScrollRange(b, SB_HORZ, 0, 0, 1) && !has_bit(b, WS_HSCROLL) && client_is(b, 100, 80));

    /* ---- ShowScrollBar ---- */
    CHECK(ShowScrollBar(b, SB_BOTH, 1) && has_bit(b, WS_VSCROLL) && has_bit(b, WS_HSCROLL) && client_is(b, 84, 64));
    CHECK(ShowScrollBar(b, SB_VERT, 0) && !has_bit(b, WS_VSCROLL) && has_bit(b, WS_HSCROLL) && client_is(b, 100, 64));
    CHECK(ShowScrollBar(b, SB_BOTH, 0) && client_is(b, 100, 80));
    CHECK(ShowScrollBar(b, SB_HORZ, 0) && client_is(b, 100, 80)); /* already gone: no change */
    SetLastError(0);
    CHECK(!ShowScrollBar((HWND)0x1234, SB_VERT, 1) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(SetScrollInfo((HWND)0x1234, SB_VERT, &si, 1) == 0 && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(SetScrollInfo(a, 9, &si, 1) == 0 && GetLastError() == 87);

    /* ---- a child's bars are its own ---- */
    HWND parent = make("Parent", WS_VISIBLE, 200, 150, 0);
    HWND kid = make("Kid", WS_VISIBLE | WS_VSCROLL, 100, 100, parent);
    CHECK(client_is(kid, 84, 100) && client_is(parent, 200, 150));
    SCROLLINFO ks = {sizeof ks, SIF_RANGE | SIF_PAGE | SIF_POS, 0, 9, 10, 0, 0};
    SetScrollInfo(kid, SB_VERT, &ks, 1);
    CHECK(!has_bit(kid, WS_VSCROLL) && client_is(kid, 100, 100) && client_is(parent, 200, 150));
    CHECK(DestroyWindow(kid) && DestroyWindow(parent) && DestroyWindow(b) && DestroyWindow(plain) && DestroyWindow(a));

    /* ---- the harness uses the bars ---- */
    if (!hosted()) ExitProcess(first_failed);
    host_mode = 1;
    HWND host = CreateWindowExA(0, "Bars", "v=0 h=0", WS_POPUP | WS_VISIBLE | WS_VSCROLL | WS_HSCROLL, 0, 0, 200, 120, 0, 0, 0, 0);
    CHECK(host);
    SCROLLINFO v = {sizeof v, SIF_RANGE | SIF_PAGE | SIF_POS, 0, 99, 10, 0, 0};
    SCROLLINFO hz = {sizeof hz, SIF_RANGE | SIF_PAGE | SIF_POS, 0, 49, 10, 0, 0};
    SetScrollInfo(host, SB_VERT, &v, 1);
    SetScrollInfo(host, SB_HORZ, &hz, 1);
    MSG msg;
    while (GetMessageA(&msg, 0, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageA(&msg);
    }
    ExitProcess(first_failed);
    return 0;
}
