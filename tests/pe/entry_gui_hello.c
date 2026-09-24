/*
 * An ordinary Win32 GUI program, the first meant to be looked at: a
 * resizable window titled "Hello from Tequila" showing a banner, a line of
 * text, a few shapes and its own client size, repainted whenever it is
 * resized. What is typed appears on a line of its own (Backspace works),
 * and each left click leaves a small red mark where it landed (TQ22f).
 * Closing the window ends the program with exit code 0. Nothing
 * in it knows about Tequila; it is the kind of program Campaign 2 exists
 * to run (TQ22e: the first Windows GUI executable on a Linux desktop).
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
typedef unsigned short WCHAR;
typedef LRESULT(__stdcall *WNDPROC)(HWND, UINT, WPARAM, LPARAM);

typedef struct {
    UINT cbSize, style;
    WNDPROC lpfnWndProc;
    int cbClsExtra, cbWndExtra;
    HANDLE hInstance, hIcon, hCursor;
    HGDIOBJ hbrBackground;
    const WCHAR *lpszMenuName, *lpszClassName;
    HANDLE hIconSm;
} WNDCLASSEXW;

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

__declspec(dllimport) void __stdcall ExitProcess(DWORD code);
__declspec(dllimport) ATOM __stdcall RegisterClassExW(const WNDCLASSEXW *wc);
__declspec(dllimport) HWND __stdcall CreateWindowExW(DWORD ex, const WCHAR *cls, const WCHAR *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) BOOL __stdcall ShowWindow(HWND hwnd, int cmd);
__declspec(dllimport) BOOL __stdcall UpdateWindow(HWND hwnd);
__declspec(dllimport) LRESULT __stdcall DefWindowProcW(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) void __stdcall PostQuitMessage(int code);
__declspec(dllimport) BOOL __stdcall GetMessageW(MSG *msg, HWND hwnd, UINT min, UINT max);
__declspec(dllimport) BOOL __stdcall TranslateMessage(const MSG *msg);
__declspec(dllimport) LRESULT __stdcall DispatchMessageW(const MSG *msg);
__declspec(dllimport) BOOL __stdcall GetClientRect(HWND hwnd, RECT *r);
__declspec(dllimport) HDC __stdcall BeginPaint(HWND hwnd, PAINTSTRUCT *ps);
__declspec(dllimport) BOOL __stdcall EndPaint(HWND hwnd, const PAINTSTRUCT *ps);
__declspec(dllimport) int __stdcall FillRect(HDC hdc, const RECT *r, HGDIOBJ brush);
__declspec(dllimport) HGDIOBJ __stdcall CreateSolidBrush(DWORD color);
__declspec(dllimport) HGDIOBJ __stdcall CreatePen(int style, int width, DWORD color);
__declspec(dllimport) HGDIOBJ __stdcall SelectObject(HDC hdc, HGDIOBJ obj);
__declspec(dllimport) BOOL __stdcall DeleteObject(HGDIOBJ obj);
__declspec(dllimport) BOOL __stdcall Rectangle(HDC hdc, int l, int t, int r, int b);
__declspec(dllimport) BOOL __stdcall MoveToEx(HDC hdc, int x, int y, void *old);
__declspec(dllimport) BOOL __stdcall LineTo(HDC hdc, int x, int y);
__declspec(dllimport) DWORD __stdcall SetTextColor(HDC hdc, DWORD color);
__declspec(dllimport) int __stdcall SetBkMode(HDC hdc, int mode);
__declspec(dllimport) BOOL __stdcall TextOutW(HDC hdc, int x, int y, const WCHAR *s, int n);
__declspec(dllimport) BOOL __stdcall InvalidateRect(HWND hwnd, const RECT *r, BOOL erase);

#define WM_DESTROY 0x0002
#define WM_PAINT 0x000F
#define WM_CHAR 0x0102
#define WM_LBUTTONDOWN 0x0201
#define WS_OVERLAPPEDWINDOW 0x00CF0000
#define CW_USEDEFAULT ((int)0x80000000)
#define CS_VREDRAW 1
#define CS_HREDRAW 2
#define COLOR_WINDOW 5
#define SW_SHOW 5
#define PS_SOLID 0
#define TRANSPARENT 1
#define RGB(r, g, b) ((DWORD)(r) | ((DWORD)(g) << 8) | ((DWORD)(b) << 16))
#define W(s) ((const WCHAR *)u##s)

static int wlen(const WCHAR *s) {
    int n = 0;
    while (s[n]) n++;
    return n;
}

/* "Client area: W x H" into buf. */
static int describe(WCHAR *buf, int w, int h) {
    const WCHAR *prefix = W("Client area: ");
    int n = 0;
    while (prefix[n]) { buf[n] = prefix[n]; n++; }
    int values[2] = {w, h};
    for (int v = 0; v < 2; v++) {
        WCHAR digits[12];
        int d = 0, x = values[v];
        do { digits[d++] = (WCHAR)('0' + x % 10); x /= 10; } while (x);
        while (d) buf[n++] = digits[--d];
        if (v == 0) { buf[n++] = ' '; buf[n++] = 'x'; buf[n++] = ' '; }
    }
    return n;
}

/* What has been typed, and where the clicks were. */
static WCHAR typed[64] = {'T', 'y', 'p', 'e', 'd', ':', ' '};
static int typed_len = 7;
static struct { int x, y; } clicks[32];
static int click_count;

static void paint(HWND hwnd, HDC hdc) {
    RECT client;
    GetClientRect(hwnd, &client);

    /* A banner across the top. */
    RECT banner = {0, 0, client.right, 48};
    HGDIOBJ blue = CreateSolidBrush(RGB(0, 120, 215));
    FillRect(hdc, &banner, blue);
    DeleteObject(blue);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, RGB(255, 255, 255));
    const WCHAR *title = W("Hello from Tequila");
    TextOutW(hdc, 16, 20, title, wlen(title));

    SetTextColor(hdc, RGB(0, 0, 0));
    const WCHAR *line = W("A Windows x86-64 program, drawing on Linux. No Wine.");
    TextOutW(hdc, 16, 64, line, wlen(line));
    WCHAR size[40];
    TextOutW(hdc, 16, 84, size, describe(size, client.right, client.bottom));

    /* Shapes: an outlined box, a filled one, and a diagonal. */
    HGDIOBJ pen = CreatePen(PS_SOLID, 2, RGB(200, 30, 30));
    HGDIOBJ old_pen = SelectObject(hdc, pen);
    HGDIOBJ yellow = CreateSolidBrush(RGB(255, 210, 0));
    HGDIOBJ old_brush = SelectObject(hdc, yellow);
    Rectangle(hdc, 16, 112, 136, 192);
    MoveToEx(hdc, 160, 112, 0);
    LineTo(hdc, 280, 192);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen);
    DeleteObject(yellow);
    SetTextColor(hdc, RGB(0, 0, 128));
    TextOutW(hdc, 160, 200, typed, typed_len);
    HGDIOBJ red = CreateSolidBrush(RGB(220, 0, 0));
    for (int i = 0; i < click_count; i++) {
        RECT mark = {clicks[i].x - 3, clicks[i].y - 3, clicks[i].x + 3, clicks[i].y + 3};
        FillRect(hdc, &mark, red);
    }
    DeleteObject(red);

    HGDIOBJ green = CreateSolidBrush(RGB(16, 124, 16));
    RECT corner = {client.right - 40, client.bottom - 40, client.right - 16, client.bottom - 16};
    FillRect(hdc, &corner, green);
    DeleteObject(green);
}

static LRESULT __stdcall proc(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    switch (message) {
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC hdc = BeginPaint(hwnd, &ps);
        paint(hwnd, hdc);
        EndPaint(hwnd, &ps);
        return 0;
    }
    case WM_CHAR:
        if (w == 8 && typed_len > 7) typed_len--; /* Backspace */
        else if (w >= 32 && typed_len < 64) typed[typed_len++] = (WCHAR)w;
        InvalidateRect(hwnd, 0, 1);
        return 0;
    case WM_LBUTTONDOWN:
        if (click_count < 32) {
            clicks[click_count].x = (int)(short)(l & 0xFFFF);
            clicks[click_count].y = (int)(short)((l >> 16) & 0xFFFF);
            click_count++;
        }
        InvalidateRect(hwnd, 0, 1);
        return 0;
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(hwnd, message, w, l);
}

static WNDCLASSEXW wc;

unsigned entry(void) {
    wc.cbSize = sizeof wc;
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = proc;
    wc.hbrBackground = (HGDIOBJ)(COLOR_WINDOW + 1);
    wc.lpszClassName = W("TequilaHello");
    if (!RegisterClassExW(&wc)) ExitProcess(1);
    HWND hwnd = CreateWindowExW(0, W("TequilaHello"), W("Hello from Tequila"), WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, 0,
                                480, 260, 0, 0, 0, 0);
    if (!hwnd) ExitProcess(2);
    ShowWindow(hwnd, SW_SHOW);
    UpdateWindow(hwnd);

    MSG msg;
    while (GetMessageW(&msg, 0, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    ExitProcess((DWORD)msg.wParam);
    return 0;
}
