/*
 * Exercises GDI drawing through gdi32: pens (created and stock),
 * SelectObject and what it hands back, MoveToEx/LineTo, Rectangle with a
 * pen and brush and with the null pen, SetPixel/GetPixel, and text:
 * SetTextColor/SetBkColor/SetBkMode, TextOutA/W and GetTextExtentPoint32.
 * Exits with 0 if every check held, else 1 + the first that did not (each
 * failure is also named on standard error).
 *
 * It draws in a 120x80 borderless pop-up (client area = window), on a white
 * background; the tests that run it check the pixels:
 *   a red line from (10, 10) to (50, 10), last point excluded;
 *   a 3-pixel-wide green line from (10, 20) to (40, 20);
 *   a rectangle (60, 5)-(100, 25): blue outline, yellow inside;
 *   a null-pen rectangle (5, 40)-(15, 50): gray, one pixel smaller;
 *   a dark green pixel at (110, 5);
 *   "Hi" at (10, 60) in navy on yellow (opaque), and "Hi" at (40, 60) in
 *   navy with no background (transparent), and L"Hi" at (70, 60).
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
    const char *lpszMenuName, *lpszClassName;
    HANDLE hIconSm;
} WNDCLASSEXA;

typedef struct { int32_t left, top, right, bottom; } RECT;
typedef struct { int32_t x, y; } POINT;
typedef struct { int32_t cx, cy; } SIZE;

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
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) void __stdcall PostQuitMessage(int code);
__declspec(dllimport) BOOL __stdcall GetMessageA(MSG *msg, HWND hwnd, UINT min, UINT max);
__declspec(dllimport) LRESULT __stdcall DispatchMessageA(const MSG *msg);
__declspec(dllimport) HDC __stdcall BeginPaint(HWND hwnd, PAINTSTRUCT *ps);
__declspec(dllimport) BOOL __stdcall EndPaint(HWND hwnd, const PAINTSTRUCT *ps);

__declspec(dllimport) HGDIOBJ __stdcall CreatePen(int style, int width, DWORD color);
__declspec(dllimport) HGDIOBJ __stdcall CreateSolidBrush(DWORD color);
__declspec(dllimport) HGDIOBJ __stdcall GetStockObject(int index);
__declspec(dllimport) HGDIOBJ __stdcall SelectObject(HDC hdc, HGDIOBJ obj);
__declspec(dllimport) BOOL __stdcall DeleteObject(HGDIOBJ obj);
__declspec(dllimport) BOOL __stdcall MoveToEx(HDC hdc, int x, int y, POINT *old);
__declspec(dllimport) BOOL __stdcall LineTo(HDC hdc, int x, int y);
__declspec(dllimport) BOOL __stdcall Rectangle(HDC hdc, int l, int t, int r, int b);
__declspec(dllimport) DWORD __stdcall SetPixel(HDC hdc, int x, int y, DWORD color);
__declspec(dllimport) DWORD __stdcall GetPixel(HDC hdc, int x, int y);
__declspec(dllimport) DWORD __stdcall SetTextColor(HDC hdc, DWORD color);
__declspec(dllimport) DWORD __stdcall SetBkColor(HDC hdc, DWORD color);
__declspec(dllimport) int __stdcall SetBkMode(HDC hdc, int mode);
__declspec(dllimport) BOOL __stdcall TextOutA(HDC hdc, int x, int y, const char *s, int n);
__declspec(dllimport) BOOL __stdcall TextOutW(HDC hdc, int x, int y, const WCHAR *s, int n);
__declspec(dllimport) BOOL __stdcall GetTextExtentPoint32A(HDC hdc, const char *s, int n, SIZE *size);

#define WM_PAINT 0x000F
#define WS_POPUP 0x80000000
#define WS_VISIBLE 0x10000000
#define COLOR_WINDOW 5
#define PS_SOLID 0
#define GRAY_BRUSH 2
#define BLACK_PEN 7
#define NULL_PEN 8
#define TRANSPARENT 1
#define OPAQUE 2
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

static int painted;
static const WCHAR wide_hi[] = {'H', 'i', 0};

static void paint(HDC hdc) {
    POINT old;
    HGDIOBJ red = CreatePen(PS_SOLID, 1, RGB(255, 0, 0));
    HGDIOBJ previous = SelectObject(hdc, red);
    check(previous == GetStockObject(BLACK_PEN), 1); /* a new DC's pen */
    check(MoveToEx(hdc, 10, 10, &old) && old.x == 0 && old.y == 0, 2);
    check(LineTo(hdc, 50, 10), 3);
    check(MoveToEx(hdc, 0, 0, &old) && old.x == 50 && old.y == 10, 4); /* LineTo moved it */

    HGDIOBJ green = CreatePen(PS_SOLID, 3, RGB(0, 255, 0));
    check(SelectObject(hdc, green) == red, 5);
    MoveToEx(hdc, 10, 20, 0);
    LineTo(hdc, 40, 20);

    HGDIOBJ blue = CreatePen(PS_SOLID, 1, RGB(0, 0, 255));
    HGDIOBJ yellow = CreateSolidBrush(RGB(255, 255, 0));
    SelectObject(hdc, blue);
    HGDIOBJ old_brush = SelectObject(hdc, yellow);
    check(old_brush != 0, 6);
    check(Rectangle(hdc, 60, 5, 100, 25), 7);

    SelectObject(hdc, GetStockObject(NULL_PEN));
    SelectObject(hdc, GetStockObject(GRAY_BRUSH));
    check(Rectangle(hdc, 5, 40, 15, 50), 8);

    check(SetPixel(hdc, 110, 5, RGB(0, 128, 0)) == RGB(0, 128, 0), 9);
    check(GetPixel(hdc, 110, 5) == RGB(0, 128, 0), 10);
    check(GetPixel(hdc, 0, 0) == RGB(255, 255, 255), 11); /* erased white */
    check(GetPixel(hdc, 500, 500) == 0xFFFFFFFFu, 12);     /* outside: CLR_INVALID */

    check(SetTextColor(hdc, RGB(0, 0, 128)) == RGB(0, 0, 0), 13);
    check(SetBkColor(hdc, RGB(255, 255, 0)) == RGB(255, 255, 255), 14);
    check(TextOutA(hdc, 10, 60, "Hi", 2), 15);
    check(SetBkMode(hdc, TRANSPARENT) == OPAQUE, 16);
    check(TextOutA(hdc, 40, 60, "Hi!", 2), 17); /* the count, not the terminator, ends it */
    check(TextOutW(hdc, 70, 60, wide_hi, 2), 18);
    SIZE size;
    check(GetTextExtentPoint32A(hdc, "Hello", 5, &size) && size.cx > 0 && size.cy > 0, 19);

    SelectObject(hdc, GetStockObject(BLACK_PEN));
    SelectObject(hdc, old_brush);
    check(DeleteObject(red) && DeleteObject(green) && DeleteObject(blue) && DeleteObject(yellow), 20);
}

static LRESULT __stdcall proc(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    if (message == WM_PAINT) {
        PAINTSTRUCT ps;
        HDC hdc = BeginPaint(hwnd, &ps);
        paint(hdc);
        EndPaint(hwnd, &ps);
        painted++;
        PostQuitMessage(0);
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
    wc.lpszClassName = "TqDraw";
    RegisterClassExA(&wc);
    HWND hwnd = CreateWindowExA(0, "TqDraw", "Tequila draw", WS_POPUP | WS_VISIBLE, 0, 0, 120, 80, 0, 0, 0, 0);
    check(hwnd != 0, 0);
    while (GetMessageA(&msg, 0, 0, 0) > 0) DispatchMessageA(&msg);
    check(painted == 1, 21);
    ExitProcess(first_failed);
    return 0xFFFF;
}
