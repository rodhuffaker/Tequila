/*
 * Exercises painting through user32 and gdi32: window and client geometry,
 * WM_PAINT arriving for a shown window (and not for a hidden one),
 * BeginPaint erasing with the class background, FillRect with solid, stock
 * and system-color brushes, a child window painting inside its parent,
 * GetDC/ReleaseDC outside a paint, and InvalidateRect/ValidateRect/
 * GetUpdateRect. Exits with 0 if every check held, else 1 + the first that
 * did not (each failure is also named on standard error).
 *
 * What it draws, in the 200x100 client area of its main window, is checked
 * pixel by pixel by the tests that run it (through the headless display):
 *   white background (COLOR_WINDOW), a red 40x20 box at (10, 10), a green
 *   50x10 box at (150, 0) drawn through GetDC, a black 10x10 box at (0, 90)
 *   from a stock brush, and a child window at (100, 40) whose client area
 *   is COLOR_HIGHLIGHT blue.
 */
#include <stdint.h>

typedef void *HANDLE;
typedef void *HWND;
typedef void *HDC;
typedef void *HBRUSH;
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
    HANDLE hInstance, hIcon, hCursor;
    HBRUSH hbrBackground;
    const char *lpszMenuName, *lpszClassName;
    HANDLE hIconSm;
} WNDCLASSEXA;

typedef struct { int32_t left, top, right, bottom; } RECT;

typedef struct {
    HDC hdc;
    BOOL fErase;
    RECT rcPaint;
    BOOL fRestore, fIncUpdate;
    unsigned char rgbReserved[32];
} PAINTSTRUCT;

typedef struct {
    HWND hwnd;
    UINT message;
    WPARAM wParam;
    LPARAM lParam;
    DWORD time;
    int32_t x, y;
    DWORD lPrivate;
} MSG;

__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);

__declspec(dllimport) ATOM __stdcall RegisterClassExA(const WNDCLASSEXA *wc);
__declspec(dllimport) HWND __stdcall CreateWindowExA(DWORD ex, const char *cls, const char *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) BOOL __stdcall ShowWindow(HWND hwnd, int cmd);
__declspec(dllimport) BOOL __stdcall IsWindowVisible(HWND hwnd);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) void __stdcall PostQuitMessage(int code);
__declspec(dllimport) BOOL __stdcall GetMessageA(MSG *msg, HWND hwnd, UINT min, UINT max);
__declspec(dllimport) BOOL __stdcall PeekMessageA(MSG *msg, HWND hwnd, UINT min, UINT max, UINT remove);
__declspec(dllimport) LRESULT __stdcall DispatchMessageA(const MSG *msg);
__declspec(dllimport) BOOL __stdcall GetClientRect(HWND hwnd, RECT *r);
__declspec(dllimport) BOOL __stdcall GetWindowRect(HWND hwnd, RECT *r);
__declspec(dllimport) BOOL __stdcall AdjustWindowRectEx(RECT *r, DWORD style, BOOL menu, DWORD ex);
__declspec(dllimport) int __stdcall GetSystemMetrics(int index);
__declspec(dllimport) DWORD __stdcall GetSysColor(int index);
__declspec(dllimport) HDC __stdcall BeginPaint(HWND hwnd, PAINTSTRUCT *ps);
__declspec(dllimport) BOOL __stdcall EndPaint(HWND hwnd, const PAINTSTRUCT *ps);
__declspec(dllimport) HDC __stdcall GetDC(HWND hwnd);
__declspec(dllimport) int __stdcall ReleaseDC(HWND hwnd, HDC hdc);
__declspec(dllimport) int __stdcall FillRect(HDC hdc, const RECT *r, HBRUSH brush);
__declspec(dllimport) BOOL __stdcall InvalidateRect(HWND hwnd, const RECT *r, BOOL erase);
__declspec(dllimport) BOOL __stdcall ValidateRect(HWND hwnd, const RECT *r);
__declspec(dllimport) BOOL __stdcall GetUpdateRect(HWND hwnd, RECT *r, BOOL erase);
__declspec(dllimport) BOOL __stdcall UpdateWindow(HWND hwnd);
__declspec(dllimport) HBRUSH __stdcall CreateSolidBrush(DWORD color);
__declspec(dllimport) HANDLE __stdcall GetStockObject(int index);
__declspec(dllimport) BOOL __stdcall DeleteObject(HANDLE obj);

#define WM_PAINT 0x000F
#define WS_OVERLAPPEDWINDOW 0x00CF0000
#define WS_POPUP 0x80000000
#define WS_CHILD 0x40000000
#define WS_VISIBLE 0x10000000
#define WS_BORDER 0x00800000
#define PM_REMOVE 1
#define SW_SHOW 5
#define SM_CXSCREEN 0
#define SM_CYCAPTION 4
#define COLOR_WINDOW 5
#define COLOR_HIGHLIGHT 13
#define BLACK_BRUSH 4
#define RGB(r, g, b) ((DWORD)(r) | ((DWORD)(g) << 8) | ((DWORD)(b) << 16))

static DWORD first_failed = 0;
static void check(int ok, int n) {
    if (ok) return;
    if (!first_failed) first_failed = (DWORD)n + 1;
    char msg[] = "check NN failed\n";
    msg[6] = (char)('0' + n / 10);
    msg[7] = (char)('0' + n % 10);
    DWORD written;
    WriteFile(GetStdHandle((DWORD)-12), msg, sizeof msg - 1, &written, 0);
}

static int rect_is(const RECT *r, int l, int t, int rr, int b) {
    return r->left == l && r->top == t && r->right == rr && r->bottom == b;
}

static HWND main_hwnd, child_hwnd;
static int main_paints, child_paints;
static int first_paint_ok;

static LRESULT __stdcall main_proc(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    if (message == WM_PAINT && hwnd == main_hwnd) {
        PAINTSTRUCT ps;
        HDC hdc = BeginPaint(hwnd, &ps);
        if (main_paints++ == 0) {
            /* The class background erased it (fErase FALSE); all of it
             * needed painting. */
            first_paint_ok = hdc && ps.hdc == hdc && !ps.fErase && rect_is(&ps.rcPaint, 0, 0, 200, 100);
        }
        HBRUSH red = CreateSolidBrush(RGB(255, 0, 0));
        RECT box = {10, 10, 50, 30};
        FillRect(hdc, &box, red);
        DeleteObject(red);
        RECT corner = {0, 90, 10, 100};
        FillRect(hdc, &corner, (HBRUSH)GetStockObject(BLACK_BRUSH));
        EndPaint(hwnd, &ps);
        return 0;
    }
    if (message == WM_PAINT && hwnd == child_hwnd) {
        /* Painted after its parent; DefWindowProc erases it. Then the loop
         * can end: WM_QUIT comes before any further WM_PAINT. */
        child_paints++;
        LRESULT result = DefWindowProcA(hwnd, message, w, l);
        PostQuitMessage(0);
        return result;
    }
    return DefWindowProcA(hwnd, message, w, l);
}

static WNDCLASSEXA wc, wc_child;

unsigned entry(void) {
    MSG msg;
    RECT r;

    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = main_proc;
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    wc.lpszClassName = "TqPaint";
    check(RegisterClassExA(&wc) != 0, 0);
    wc_child = wc;
    wc_child.hbrBackground = (HBRUSH)(COLOR_HIGHLIGHT + 1);
    wc_child.lpszClassName = "TqPaintChild";
    check(RegisterClassExA(&wc_child) != 0, 1);

    /* 216x139 overall is a 200x100 client area inside an overlapped
     * window's 8-pixel frame and 23-pixel caption. */
    main_hwnd = CreateWindowExA(0, "TqPaint", "Tequila paint", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 100, 100, 216, 139,
                                0, 0, 0, 0);
    check(main_hwnd != 0 && IsWindowVisible(main_hwnd), 2);
    check(GetClientRect(main_hwnd, &r) && rect_is(&r, 0, 0, 200, 100), 3);
    check(GetWindowRect(main_hwnd, &r) && rect_is(&r, 100, 100, 316, 239), 4);
    RECT adjusted = {0, 0, 200, 100};
    check(AdjustWindowRectEx(&adjusted, WS_OVERLAPPEDWINDOW, 0, 0) && rect_is(&adjusted, -8, -31, 208, 108), 5);
    check(GetSystemMetrics(SM_CXSCREEN) > 0 && GetSystemMetrics(SM_CYCAPTION) == 23, 6);
    check(GetSysColor(COLOR_WINDOW) == RGB(255, 255, 255), 7);

    /* A child with a 1-pixel border: its client area starts at (101, 41). */
    child_hwnd = CreateWindowExA(0, "TqPaintChild", 0, WS_CHILD | WS_VISIBLE | WS_BORDER, 100, 40, 60, 50, main_hwnd,
                                 (HANDLE)1, 0, 0);
    check(child_hwnd && GetClientRect(child_hwnd, &r) && rect_is(&r, 0, 0, 58, 48), 8);
    check(GetWindowRect(child_hwnd, &r) && rect_is(&r, 108 + 100, 131 + 40, 108 + 160, 131 + 90), 9);

    /* A hidden window needs painting but gets no WM_PAINT until shown. */
    HWND hidden = CreateWindowExA(0, "TqPaint", 0, WS_POPUP, 0, 0, 10, 10, 0, 0, 0, 0);
    InvalidateRect(hidden, 0, 1);
    check(!PeekMessageA(&msg, hidden, 0, 0, 0), 10);
    ShowWindow(hidden, SW_SHOW);
    check(PeekMessageA(&msg, hidden, 0, 0, 0) && msg.message == WM_PAINT && msg.hwnd == hidden, 11);
    UpdateWindow(hidden); /* painted (DefWindowProc) and validated */
    check(!PeekMessageA(&msg, hidden, 0, 0, 0), 12);

    /* The shown windows paint through the ordinary message loop: parent
     * first, then the child on top, then the quit the child posts. */
    int order_ok = 1;
    while (GetMessageA(&msg, 0, 0, 0) > 0) {
        if (msg.message == WM_PAINT && msg.hwnd == child_hwnd && main_paints == 0) order_ok = 0;
        DispatchMessageA(&msg);
    }
    check(msg.message == 0x0012 && order_ok, 13);
    check(main_paints == 1 && first_paint_ok, 14);
    check(child_paints == 1, 15);

    /* Outside a paint: GetDC draws too, and ReleaseDC presents it. */
    HDC dc = GetDC(main_hwnd);
    RECT green_box = {150, 0, 200, 10};
    HBRUSH green = CreateSolidBrush(RGB(0, 255, 0));
    check(dc && FillRect(dc, &green_box, green), 16);
    check(ReleaseDC(main_hwnd, dc) == 1 && DeleteObject(green), 17);

    /* The update region, as a bounding rectangle. */
    RECT small = {0, 0, 5, 5};
    InvalidateRect(main_hwnd, &small, 0);
    check(GetUpdateRect(main_hwnd, &r, 0) && rect_is(&r, 0, 0, 5, 5), 18);
    ValidateRect(main_hwnd, 0);
    check(!GetUpdateRect(main_hwnd, &r, 0) && rect_is(&r, 0, 0, 0, 0), 19);

    ExitProcess(first_failed);
    return 0xFFFF;
}
