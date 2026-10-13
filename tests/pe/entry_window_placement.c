/* GetWindowPlacement reports the current normal rectangle and visibility. */
#include <stdint.h>
typedef void *HWND;
typedef void *HANDLE;
typedef unsigned UINT;
typedef unsigned DWORD;
typedef int BOOL;
typedef uint64_t WPARAM;
typedef int64_t LPARAM;
typedef int64_t LRESULT;
typedef LRESULT (__stdcall *WNDPROC)(HWND, UINT, WPARAM, LPARAM);
typedef struct { int32_t x, y; } POINT;
typedef struct { int32_t left, top, right, bottom; } RECT;
typedef struct { UINT length, flags, showCmd; POINT ptMinPosition, ptMaxPosition; RECT rcNormalPosition; } WINDOWPLACEMENT;
typedef struct {
    UINT cbSize, style;
    WNDPROC lpfnWndProc;
    int cbClsExtra, cbWndExtra;
    HANDLE hInstance, hIcon, hCursor, hbrBackground;
    const char *lpszMenuName, *lpszClassName;
    HANDLE hIconSm;
} WNDCLASSEXA;
__declspec(dllimport) unsigned short __stdcall RegisterClassExA(const WNDCLASSEXA *);
__declspec(dllimport) HWND __stdcall CreateWindowExA(DWORD, const char *, const char *, DWORD, int, int, int, int, HWND, HANDLE, HANDLE, void *);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) BOOL __stdcall GetWindowPlacement(HWND, WINDOWPLACEMENT *);
__declspec(dllimport) BOOL __stdcall MoveWindow(HWND, int, int, int, int, BOOL);
__declspec(dllimport) BOOL __stdcall ShowWindow(HWND, int);
__declspec(dllimport) DWORD __stdcall GetLastError(void);

static LRESULT __stdcall proc(HWND h, UINT m, WPARAM w, LPARAM l) { return DefWindowProcA(h, m, w, l); }
unsigned entry(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = proc;
    wc.lpszClassName = "PlacementTest";
    if (!RegisterClassExA(&wc)) return 1;
    HWND h = CreateWindowExA(0, "PlacementTest", "test", 0, 50, 60, 236, 149, 0, 0, 0, 0);
    if (!h) return 2;
    WINDOWPLACEMENT p = {0};
    p.length = sizeof p;
    if (!GetWindowPlacement(h, &p)) return 3;
    if (p.length != sizeof p || p.showCmd != 1 || p.rcNormalPosition.left != 50 ||
        p.rcNormalPosition.top != 60 || p.rcNormalPosition.right != 286 ||
        p.rcNormalPosition.bottom != 209) return 4;
    ShowWindow(h, 5); /* previously hidden */
    if (!MoveWindow(h, 70, 80, 200, 100, 1)) return 5;
    if (!GetWindowPlacement(h, &p) || p.showCmd != 1 || p.rcNormalPosition.left != 70 ||
        p.rcNormalPosition.top != 80 || p.rcNormalPosition.right != 270 ||
        p.rcNormalPosition.bottom != 180) return 6;
    p.length = 0;
    if (GetWindowPlacement(h, &p)) return 7;
    p.length = sizeof p;
    if (GetWindowPlacement(0, &p) || GetLastError() != 1400) return 8;
    return 0;
}
