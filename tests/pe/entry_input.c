/*
 * Exercises keyboard, mouse, focus and activation through user32. Before
 * its message loop it checks what showing a window does (it becomes active
 * and takes the focus) and SetFocus's messages. Then the test that runs it
 * plays the user through the headless display, all at once:
 *
 *   Shift down, H down ("H"), H up, Shift up, I down ("i"), I up;
 *   pointer to (20, 30), then (110, 50) over the child; left button down
 *   (the child captures the mouse); pointer to (5, 5), outside the child;
 *   left button up (the child releases the capture); one wheel notch;
 *   Alt down, F4 down, which closes the window.
 *
 * Input is routed as the program takes it, so the capture set on the
 * button press decides where the next move goes. Exits with 0 if every
 * check held, else 1 + the first that did not (each failure is also named
 * on standard error). The window shows what was typed, at (10, 10).
 */
#include <stdint.h>

typedef void *HANDLE;
typedef void *HWND;
typedef void *HDC;
typedef void *HGDIOBJ;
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
    HGDIOBJ hbrBackground;
    const char *lpszMenuName, *lpszClassName;
    HANDLE hIconSm;
} WNDCLASSEXA;

typedef struct { int32_t left, top, right, bottom; } RECT;
typedef struct { int32_t x, y; } POINT;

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
__declspec(dllimport) BOOL __stdcall IsWindow(HWND hwnd);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) void __stdcall PostQuitMessage(int code);
__declspec(dllimport) BOOL __stdcall GetMessageA(MSG *msg, HWND hwnd, UINT min, UINT max);
__declspec(dllimport) BOOL __stdcall TranslateMessage(const MSG *msg);
__declspec(dllimport) LRESULT __stdcall DispatchMessageA(const MSG *msg);
__declspec(dllimport) HWND __stdcall GetFocus(void);
__declspec(dllimport) HWND __stdcall SetFocus(HWND hwnd);
__declspec(dllimport) HWND __stdcall GetActiveWindow(void);
__declspec(dllimport) HWND __stdcall SetCapture(HWND hwnd);
__declspec(dllimport) BOOL __stdcall ReleaseCapture(void);
__declspec(dllimport) HWND __stdcall GetCapture(void);
__declspec(dllimport) short __stdcall GetKeyState(int vk);
__declspec(dllimport) BOOL __stdcall GetCursorPos(POINT *p);
__declspec(dllimport) BOOL __stdcall ScreenToClient(HWND hwnd, POINT *p);
__declspec(dllimport) BOOL __stdcall InvalidateRect(HWND hwnd, const RECT *r, BOOL erase);
__declspec(dllimport) HDC __stdcall BeginPaint(HWND hwnd, PAINTSTRUCT *ps);
__declspec(dllimport) BOOL __stdcall EndPaint(HWND hwnd, const PAINTSTRUCT *ps);
__declspec(dllimport) BOOL __stdcall TextOutA(HDC hdc, int x, int y, const char *s, int n);

#define WM_DESTROY 0x0002
#define WM_ACTIVATE 0x0006
#define WM_SETFOCUS 0x0007
#define WM_KILLFOCUS 0x0008
#define WM_PAINT 0x000F
#define WM_KEYDOWN 0x0100
#define WM_KEYUP 0x0101
#define WM_CHAR 0x0102
#define WM_SYSKEYDOWN 0x0104
#define WM_MOUSEMOVE 0x0200
#define WM_LBUTTONDOWN 0x0201
#define WM_LBUTTONUP 0x0202
#define WM_MOUSEWHEEL 0x020A
#define WM_CAPTURECHANGED 0x0215
#define WS_OVERLAPPEDWINDOW 0x00CF0000
#define WS_CHILD 0x40000000
#define WS_VISIBLE 0x10000000
#define SW_SHOW 5
#define VK_SHIFT 0x10
#define VK_F4 0x73
#define MK_LBUTTON 1
#define COLOR_WINDOW 5
#define LOWORD(l) ((int)(short)((l) & 0xFFFF))
#define HIWORD(l) ((int)(short)(((l) >> 16) & 0xFFFF))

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

static HWND main_hwnd, child_hwnd;

/* What arrived, in order: which window and which message. */
static struct { HWND hwnd; UINT message; WPARAM w; LPARAM l; } log_[128];
static unsigned logged;
static void note(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    if (logged < 128) { log_[logged].hwnd = hwnd; log_[logged].message = message; log_[logged].w = w; log_[logged].l = l; logged++; }
}
/* The index of the first message `message` (for `hwnd`, if given) at or after `from`. */
static int find(unsigned from, HWND hwnd, UINT message) {
    for (unsigned i = from; i < logged; i++)
        if (log_[i].message == message && (!hwnd || log_[i].hwnd == hwnd)) return (int)i;
    return -1;
}

static char typed[16];
static int typed_len;
static int shift_down_at_h;
static int first_h_lparam_ok, h_up_lparam_ok;
static int pt_ok;

static LRESULT __stdcall proc(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    switch (message) {
    case WM_ACTIVATE: case WM_SETFOCUS: case WM_KILLFOCUS: case WM_KEYDOWN: case WM_KEYUP: case WM_CHAR:
    case WM_SYSKEYDOWN: case WM_MOUSEMOVE: case WM_LBUTTONDOWN: case WM_LBUTTONUP: case WM_MOUSEWHEEL:
    case WM_CAPTURECHANGED:
        note(hwnd, message, w, l);
        break;
    }
    switch (message) {
    case WM_KEYDOWN:
        if (w == 'H') {
            shift_down_at_h = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
            /* Repeat count 1, not previously down, not a release. */
            first_h_lparam_ok = (l & 0xFFFF) == 1 && !(l & (1 << 30)) && !(l & (1u << 31));
        }
        return 0;
    case WM_KEYUP:
        if (w == 'H') h_up_lparam_ok = (l & (1 << 30)) && (l & (1u << 31));
        return 0;
    case WM_CHAR:
        if (typed_len < 15) typed[typed_len++] = (char)w;
        InvalidateRect(hwnd, 0, 1);
        return 0;
    case WM_MOUSEMOVE:
        if (hwnd == main_hwnd && LOWORD(l) == 20 && HIWORD(l) == 30) {
            POINT p;
            GetCursorPos(&p);
            pt_ok = p.x == 128 && p.y == 161;
        }
        return 0;
    case WM_LBUTTONDOWN:
        if (hwnd == child_hwnd) SetCapture(hwnd);
        return 0;
    case WM_LBUTTONUP:
        if (hwnd == child_hwnd) ReleaseCapture();
        return 0;
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC hdc = BeginPaint(hwnd, &ps);
        if (hwnd == main_hwnd) TextOutA(hdc, 10, 10, typed, typed_len);
        EndPaint(hwnd, &ps);
        return 0;
    }
    case WM_DESTROY:
        if (hwnd == main_hwnd) PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(hwnd, message, w, l);
}

static WNDCLASSEXA wc;

unsigned entry(void) {
    MSG msg;
    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = proc;
    wc.hbrBackground = (HGDIOBJ)(COLOR_WINDOW + 1);
    wc.lpszClassName = "TqInput";
    RegisterClassExA(&wc);
    /* Client area 200x100 at (108, 131) on the screen; the child's client
     * area at (100, 40) in it, 60x50. */
    main_hwnd = CreateWindowExA(0, "TqInput", "Tequila input", WS_OVERLAPPEDWINDOW, 100, 100, 216, 139, 0, 0, 0, 0);
    child_hwnd = CreateWindowExA(0, "TqInput", 0, WS_CHILD | WS_VISIBLE, 100, 40, 60, 50, main_hwnd, (HANDLE)1, 0, 0);
    check(main_hwnd && child_hwnd && !GetFocus() && !GetActiveWindow(), 0);

    /* Showing it activates it, and DefWindowProc's WM_ACTIVATE gives it the
     * focus. */
    ShowWindow(main_hwnd, SW_SHOW);
    check(GetActiveWindow() == main_hwnd && GetFocus() == main_hwnd, 1);
    int a = find(0, main_hwnd, WM_ACTIVATE), f = find(0, main_hwnd, WM_SETFOCUS);
    check(a >= 0 && f > a && LOWORD(log_[a].w) == 1, 2);

    /* SetFocus: WM_KILLFOCUS to the old, WM_SETFOCUS to the new. */
    unsigned mark = logged;
    check(SetFocus(child_hwnd) == main_hwnd && GetFocus() == child_hwnd, 3);
    int k = find(mark, main_hwnd, WM_KILLFOCUS), s = find(mark, child_hwnd, WM_SETFOCUS);
    check(k >= 0 && s > k && log_[k].w == (WPARAM)child_hwnd && log_[s].w == (WPARAM)main_hwnd, 4);
    SetFocus(main_hwnd);

    mark = logged;
    while (GetMessageA(&msg, 0, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageA(&msg);
    }

    /* Typing: "Hi", each key's WM_CHAR between its down and its up. */
    check(typed_len == 2 && typed[0] == 'H' && typed[1] == 'i', 5);
    int down = find(mark, main_hwnd, WM_KEYDOWN);
    while (down >= 0 && log_[down].w != 'H') down = find(down + 1, main_hwnd, WM_KEYDOWN);
    int ch = find(down, main_hwnd, WM_CHAR), up = find(down, main_hwnd, WM_KEYUP);
    while (up >= 0 && log_[up].w != 'H') up = find(up + 1, main_hwnd, WM_KEYUP);
    check(down >= 0 && ch > down && up > ch, 6);
    check(shift_down_at_h && first_h_lparam_ok && h_up_lparam_ok, 7);

    /* The mouse: main window, then the child in its own coordinates. */
    check(pt_ok, 8);
    int in_child = find(mark, child_hwnd, WM_MOUSEMOVE);
    check(in_child >= 0 && LOWORD(log_[in_child].l) == 10 && HIWORD(log_[in_child].l) == 10, 9);
    int press = find(mark, child_hwnd, WM_LBUTTONDOWN);
    check(press >= 0 && log_[press].w == MK_LBUTTON, 10);
    /* Captured: the move outside the child still goes to it. */
    int dragged = find(press, child_hwnd, WM_MOUSEMOVE);
    check(dragged >= 0 && LOWORD(log_[dragged].l) == -95 && HIWORD(log_[dragged].l) == -35 &&
              log_[dragged].w == MK_LBUTTON,
          11);
    int release = find(press, child_hwnd, WM_LBUTTONUP), changed = find(press, child_hwnd, WM_CAPTURECHANGED);
    check(release > dragged && changed > release && !GetCapture(), 12);
    int wheel = find(mark, main_hwnd, WM_MOUSEWHEEL);
    check(wheel >= 0 && HIWORD(log_[wheel].w) == 120, 13);

    /* Alt+F4 closed it. */
    int sys = find(mark, main_hwnd, WM_SYSKEYDOWN);
    while (sys >= 0 && log_[sys].w != VK_F4) sys = find(sys + 1, main_hwnd, WM_SYSKEYDOWN);
    check(sys >= 0 && (log_[sys].l & (1 << 29)) && !IsWindow(main_hwnd), 14);

    ExitProcess(first_failed);
    return 0xFFFF;
}
