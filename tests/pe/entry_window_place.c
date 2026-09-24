/*
 * Exercises window placement and what the display host reports: WM_SIZE
 * and WM_MOVE after WM_CREATE, MoveWindow and SetWindowPos (sent
 * synchronously), and then, driven from outside by the test that runs it
 * through the headless display, a user resizing the window (WM_SIZE and a
 * full repaint, since the class has CS_HREDRAW|CS_VREDRAW), moving it
 * (WM_MOVE), and closing it (WM_SYSCOMMAND/SC_CLOSE, which DefWindowProc
 * turns into WM_CLOSE and then DestroyWindow). Exits with 0 if every check
 * held, else 1 + the first that did not (each failure is also named on
 * standard error).
 *
 * The outside test waits for each repaint before its next step: the first
 * paint, then the repaint after its resize to 300x150, then the repaint
 * this program asks for when it sees the move to (400, 300), before it
 * asks to close. Its paints fill the client area with one color per paint.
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
__declspec(dllimport) BOOL __stdcall IsWindow(HWND hwnd);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) void __stdcall PostQuitMessage(int code);
__declspec(dllimport) BOOL __stdcall GetMessageA(MSG *msg, HWND hwnd, UINT min, UINT max);
__declspec(dllimport) LRESULT __stdcall DispatchMessageA(const MSG *msg);
__declspec(dllimport) BOOL __stdcall MoveWindow(HWND hwnd, int x, int y, int w, int h, BOOL repaint);
__declspec(dllimport) BOOL __stdcall SetWindowPos(HWND hwnd, HWND after, int x, int y, int cx, int cy, UINT flags);
__declspec(dllimport) BOOL __stdcall GetClientRect(HWND hwnd, RECT *r);
__declspec(dllimport) BOOL __stdcall GetWindowRect(HWND hwnd, RECT *r);
__declspec(dllimport) BOOL __stdcall InvalidateRect(HWND hwnd, const RECT *r, BOOL erase);
__declspec(dllimport) HDC __stdcall BeginPaint(HWND hwnd, PAINTSTRUCT *ps);
__declspec(dllimport) BOOL __stdcall EndPaint(HWND hwnd, const PAINTSTRUCT *ps);
__declspec(dllimport) int __stdcall FillRect(HDC hdc, const RECT *r, HGDIOBJ brush);
__declspec(dllimport) HGDIOBJ __stdcall GetStockObject(int index);

#define WM_CREATE 0x0001
#define WM_DESTROY 0x0002
#define WM_MOVE 0x0003
#define WM_SIZE 0x0005
#define WM_PAINT 0x000F
#define WM_CLOSE 0x0010
#define WM_SYSCOMMAND 0x0112
#define SC_CLOSE 0xF060
#define WS_OVERLAPPEDWINDOW 0x00CF0000
#define WS_VISIBLE 0x10000000
#define CS_VREDRAW 1
#define CS_HREDRAW 2
#define SWP_NOSIZE 1
#define SWP_NOMOVE 2
#define SWP_NOZORDER 4
#define COLOR_WINDOW 5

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

/* The last WM_SIZE and WM_MOVE, and how many of each. */
static int size_w, size_h, move_x, move_y, sizes, moves, creates;
static int created_before_size; /* WM_CREATE came before the first WM_SIZE */
static int paints, syscommand_close, close_seen;
static int host_resize_seen, host_move_seen;

static LRESULT __stdcall proc(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    switch (message) {
    case WM_CREATE:
        creates++;
        return 0;
    case WM_SIZE:
        if (sizes++ == 0) created_before_size = creates == 1;
        size_w = (int)(short)(l & 0xFFFF);
        size_h = (int)(short)((l >> 16) & 0xFFFF);
        if (size_w == 300 && size_h == 150) host_resize_seen = 1;
        return 0;
    case WM_MOVE:
        moves++;
        move_x = (int)(short)(l & 0xFFFF);
        move_y = (int)(short)((l >> 16) & 0xFFFF);
        if (move_x == 400 && move_y == 300) {
            host_move_seen = 1;
            InvalidateRect(hwnd, 0, 0); /* tells the test it arrived */
        }
        return 0;
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC hdc = BeginPaint(hwnd, &ps);
        RECT all;
        GetClientRect(hwnd, &all);
        /* A different stock gray for each paint: WHITE, LTGRAY, GRAY. */
        FillRect(hdc, &all, GetStockObject(paints % 3));
        paints++;
        EndPaint(hwnd, &ps);
        return 0;
    }
    case WM_SYSCOMMAND:
        if ((w & 0xFFF0) == SC_CLOSE) syscommand_close = 1;
        break; /* DefWindowProc: WM_CLOSE */
    case WM_CLOSE:
        close_seen = 1;
        break; /* DefWindowProc: DestroyWindow */
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(hwnd, message, w, l);
}

static WNDCLASSEXA wc;

unsigned entry(void) {
    MSG msg;
    RECT r;
    wc.cbSize = sizeof wc;
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = proc;
    wc.hbrBackground = (HGDIOBJ)(COLOR_WINDOW + 1);
    wc.lpszClassName = "TqPlace";
    RegisterClassExA(&wc);

    /* After WM_CREATE: WM_SIZE with the client size, WM_MOVE with where
     * the client area is on the screen. */
    HWND hwnd = CreateWindowExA(0, "TqPlace", "Tequila place", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 100, 100, 216, 139, 0,
                                0, 0, 0);
    check(hwnd != 0, 0);
    check(created_before_size && sizes == 1 && size_w == 200 && size_h == 100, 1);
    check(moves == 1 && move_x == 108 && move_y == 131, 2);

    /* MoveWindow: both change, both reported before it returns. */
    check(MoveWindow(hwnd, 50, 60, 236, 149, 1), 3);
    check(sizes == 2 && size_w == 220 && size_h == 110 && moves == 2 && move_x == 58 && move_y == 91, 4);
    check(GetWindowRect(hwnd, &r) && rect_is(&r, 50, 60, 286, 209), 5);

    /* SetWindowPos with SWP_NOMOVE: a size change only. */
    check(SetWindowPos(hwnd, 0, 0, 0, 216, 139, SWP_NOMOVE | SWP_NOZORDER), 6);
    check(sizes == 3 && moves == 2 && GetClientRect(hwnd, &r) && rect_is(&r, 0, 0, 200, 100), 7);
    /* ...and SWP_NOSIZE: a move only. */
    check(SetWindowPos(hwnd, 0, 70, 80, 0, 0, SWP_NOSIZE | SWP_NOZORDER), 8);
    check(sizes == 3 && moves == 3 && move_x == 78 && move_y == 111, 9);

    /* Now the user, through the display host. */
    while (GetMessageA(&msg, 0, 0, 0) > 0) DispatchMessageA(&msg);
    check(host_resize_seen && size_w == 300 && size_h == 150, 10);
    check(host_move_seen, 11);
    check(paints == 3, 12); /* first, after the resize, after the move */
    check(syscommand_close && close_seen && !IsWindow(hwnd), 13);

    ExitProcess(first_failed);
    return 0xFFFF;
}
