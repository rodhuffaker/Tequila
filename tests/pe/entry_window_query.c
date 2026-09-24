/*
 * Exercises asking about windows and classes through user32: GetParent,
 * GetWindow (Z-order: children in creation order, top-level windows newest
 * first), IsChild, EnumChildWindows/EnumWindows (and stopping early),
 * FindWindow, GetClassName, Get/SetClassLongPtr, GetDlgCtrlID/GetDlgItem,
 * the system cursors and icons, SetCursor and MessageBeep. Exits with 0 if
 * every check held, else 1 + the first that did not (each failure is also
 * named on standard error).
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
typedef BOOL(__stdcall *WNDENUMPROC)(HWND, LPARAM);

typedef struct {
    UINT cbSize, style;
    WNDPROC lpfnWndProc;
    int cbClsExtra, cbWndExtra;
    HANDLE hInstance, hIcon, hCursor, hbrBackground;
    const char *lpszMenuName, *lpszClassName;
    HANDLE hIconSm;
} WNDCLASSEXA;

__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);

__declspec(dllimport) ATOM __stdcall RegisterClassExA(const WNDCLASSEXA *wc);
__declspec(dllimport) HWND __stdcall CreateWindowExA(DWORD ex, const char *cls, const char *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) HWND __stdcall GetParent(HWND hwnd);
__declspec(dllimport) HWND __stdcall GetWindow(HWND hwnd, UINT cmd);
__declspec(dllimport) BOOL __stdcall IsChild(HWND parent, HWND hwnd);
__declspec(dllimport) BOOL __stdcall EnumWindows(WNDENUMPROC proc, LPARAM l);
__declspec(dllimport) BOOL __stdcall EnumChildWindows(HWND parent, WNDENUMPROC proc, LPARAM l);
__declspec(dllimport) HWND __stdcall FindWindowA(const char *cls, const char *name);
__declspec(dllimport) int __stdcall GetClassNameA(HWND hwnd, char *buf, int max);
__declspec(dllimport) uint64_t __stdcall GetClassLongPtrA(HWND hwnd, int index);
__declspec(dllimport) uint64_t __stdcall SetClassLongPtrA(HWND hwnd, int index, int64_t value);
__declspec(dllimport) int __stdcall GetDlgCtrlID(HWND hwnd);
__declspec(dllimport) HWND __stdcall GetDlgItem(HWND dlg, int id);
__declspec(dllimport) HANDLE __stdcall LoadCursorA(HANDLE inst, const char *name);
__declspec(dllimport) HANDLE __stdcall LoadIconA(HANDLE inst, const char *name);
__declspec(dllimport) HANDLE __stdcall SetCursor(HANDLE cursor);
__declspec(dllimport) BOOL __stdcall MessageBeep(UINT type);

#define WS_POPUP 0x80000000
#define WS_CHILD 0x40000000
#define GW_HWNDNEXT 2
#define GW_HWNDPREV 3
#define GW_CHILD 5
#define GCLP_HBRBACKGROUND (-10)
#define GCL_CBWNDEXTRA (-18)
#define GCW_ATOM (-32)
#define COLOR_WINDOW 5
#define COLOR_BTNFACE 15
#define IDC_ARROW ((const char *)32512)
#define IDC_IBEAM ((const char *)32513)
#define IDI_APPLICATION ((const char *)32512)
#define ERROR_CONTROL_ID_NOT_FOUND 1421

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

static HWND seen[16];
static int seen_count, stop_after;
static BOOL __stdcall collect(HWND hwnd, LPARAM l) {
    (void)l;
    if (seen_count < 16) seen[seen_count++] = hwnd;
    return !(stop_after && seen_count == stop_after);
}

static int index_of(HWND h) {
    for (int i = 0; i < seen_count; i++) if (seen[i] == h) return i;
    return -1;
}

static LRESULT __stdcall proc(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    return DefWindowProcA(hwnd, message, w, l);
}

static WNDCLASSEXA wc;

unsigned entry(void) {
    char buf[32];
    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = proc;
    wc.cbClsExtra = 8;
    wc.cbWndExtra = 8;
    wc.hbrBackground = (HANDLE)(COLOR_WINDOW + 1);
    wc.lpszClassName = "TqQuery";
    ATOM atom = RegisterClassExA(&wc);

    HWND p = CreateWindowExA(0, "TqQuery", "Parent", WS_POPUP, 0, 0, 100, 100, 0, 0, 0, 0);
    HWND a = CreateWindowExA(0, "TqQuery", 0, WS_CHILD, 0, 0, 10, 10, p, (HANDLE)10, 0, 0);
    HWND a1 = CreateWindowExA(0, "TqQuery", 0, WS_CHILD, 0, 0, 5, 5, a, (HANDLE)11, 0, 0);
    HWND b = CreateWindowExA(0, "TqQuery", 0, WS_CHILD, 20, 0, 10, 10, p, (HANDLE)20, 0, 0);
    HWND q = CreateWindowExA(0, "TqQuery", "second", WS_POPUP, 0, 0, 10, 10, 0, 0, 0, 0);
    check(p && a && a1 && b && q, 0);

    check(GetParent(a) == p && GetParent(a1) == a && GetParent(p) == 0, 1);
    check(GetWindow(p, GW_CHILD) == a && GetWindow(a, GW_HWNDNEXT) == b && GetWindow(b, GW_HWNDNEXT) == 0, 2);
    check(GetWindow(b, GW_HWNDPREV) == a, 3);
    check(IsChild(p, a1) && !IsChild(a, b) && !IsChild(a, a), 4);

    /* Depth first, in Z-order; stopping early returns FALSE. */
    check(EnumChildWindows(p, collect, 0) && seen_count == 3 && seen[0] == a && seen[1] == a1 && seen[2] == b, 5);
    seen_count = 0;
    stop_after = 2;
    check(!EnumChildWindows(p, collect, 0) && seen_count == 2, 6);
    seen_count = 0;
    stop_after = 0;
    check(EnumWindows(collect, 0) && index_of(q) >= 0 && index_of(q) < index_of(p), 7); /* newest on top */

    check(FindWindowA("tqquery", "Parent") == p && FindWindowA(0, "SECOND") == q, 8);
    check(FindWindowA("NoSuchClass", 0) == 0 && FindWindowA(0, "nothing") == 0, 9);

    check(GetClassNameA(a, buf, sizeof buf) == 7 && buf[0] == 'T' && buf[7] == 0, 10);
    check(GetClassLongPtrA(p, GCLP_HBRBACKGROUND) == COLOR_WINDOW + 1, 11);
    check(SetClassLongPtrA(p, GCLP_HBRBACKGROUND, COLOR_BTNFACE + 1) == COLOR_WINDOW + 1 &&
              GetClassLongPtrA(b, GCLP_HBRBACKGROUND) == COLOR_BTNFACE + 1, /* shared by the class */
          12);
    check(GetClassLongPtrA(p, GCW_ATOM) == atom && GetClassLongPtrA(p, GCL_CBWNDEXTRA) == 8, 13);
    check(SetClassLongPtrA(a, 0, 0x55) == 0 && GetClassLongPtrA(p, 0) == 0x55, 14);

    check(GetDlgCtrlID(b) == 20 && GetDlgItem(p, 20) == b && GetDlgItem(p, 10) == a, 15);
    SetLastError(0);
    check(GetDlgItem(p, 11) == 0 && GetLastError() == ERROR_CONTROL_ID_NOT_FOUND, 16); /* a grandchild */

    HANDLE arrow = LoadCursorA(0, IDC_ARROW), beam = LoadCursorA(0, IDC_IBEAM);
    check(arrow && beam && arrow != beam && LoadIconA(0, IDI_APPLICATION), 17);
    check(LoadCursorA(0, (const char *)1) == 0, 18);
    check(SetCursor(beam) == arrow && SetCursor(arrow) == beam, 19); /* the arrow to begin with */
    check(MessageBeep(0), 20);

    ExitProcess(first_failed);
    return 0xFFFF;
}
