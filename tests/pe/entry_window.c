/*
 * Exercises windows and messages through user32, with nothing drawn: window
 * classes, creation (WM_NCCREATE/WM_CREATE and the CREATESTRUCT they carry),
 * window text through DefWindowProc, window longs and extra bytes, sent and
 * posted messages, a message posted from another thread waking GetMessage,
 * destruction order for a parent and its child, WM_CLOSE/PostQuitMessage,
 * and ANSI calls reaching a Unicode window. Exits with 0 if every check
 * held, else 1 + the first that did not (each failure is also named on
 * standard error). The exit itself happens inside a window procedure, so a
 * guest exit from a nested callback is exercised too.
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
typedef unsigned short WCHAR;
typedef LRESULT(__stdcall *WNDPROC)(HWND, UINT, WPARAM, LPARAM);
typedef DWORD(__stdcall *THREAD_PROC)(void *);

typedef struct {
    UINT cbSize, style;
    WNDPROC lpfnWndProc;
    int cbClsExtra, cbWndExtra;
    HANDLE hInstance, hIcon, hCursor, hbrBackground;
    const void *lpszMenuName, *lpszClassName;
    HANDLE hIconSm;
} WNDCLASSEX; /* the A and W forms differ only in their string types */

typedef struct {
    void *lpCreateParams;
    HANDLE hInstance, hMenu;
    HWND hwndParent;
    int cy, cx, y, x;
    int32_t style;
    const void *lpszName, *lpszClass;
    DWORD dwExStyle;
} CREATESTRUCT;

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
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);
__declspec(dllimport) HANDLE __stdcall CreateThread(void *attrs, uint64_t stack, THREAD_PROC start, void *param, DWORD flags, DWORD *id);
__declspec(dllimport) void __stdcall Sleep(DWORD ms);

__declspec(dllimport) ATOM __stdcall RegisterClassExA(const WNDCLASSEX *wc);
__declspec(dllimport) ATOM __stdcall RegisterClassExW(const WNDCLASSEX *wc);
__declspec(dllimport) BOOL __stdcall UnregisterClassA(const char *name, HANDLE instance);
__declspec(dllimport) HWND __stdcall CreateWindowExA(DWORD ex, const char *cls, const char *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) BOOL __stdcall DestroyWindow(HWND hwnd);
__declspec(dllimport) BOOL __stdcall IsWindow(HWND hwnd);
__declspec(dllimport) BOOL __stdcall ShowWindow(HWND hwnd, int cmd);
__declspec(dllimport) BOOL __stdcall UpdateWindow(HWND hwnd);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) LRESULT __stdcall DefWindowProcW(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) LRESULT __stdcall SendMessageA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) BOOL __stdcall PostMessageA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) void __stdcall PostQuitMessage(int code);
__declspec(dllimport) BOOL __stdcall GetMessageA(MSG *msg, HWND hwnd, UINT min, UINT max);
__declspec(dllimport) BOOL __stdcall PeekMessageA(MSG *msg, HWND hwnd, UINT min, UINT max, UINT remove);
__declspec(dllimport) BOOL __stdcall TranslateMessage(const MSG *msg);
__declspec(dllimport) LRESULT __stdcall DispatchMessageA(const MSG *msg);
__declspec(dllimport) int64_t __stdcall GetWindowLongPtrA(HWND hwnd, int index);
__declspec(dllimport) int64_t __stdcall SetWindowLongPtrA(HWND hwnd, int index, int64_t value);
__declspec(dllimport) BOOL __stdcall SetWindowTextA(HWND hwnd, const char *text);
__declspec(dllimport) int __stdcall GetWindowTextA(HWND hwnd, char *buf, int max);
__declspec(dllimport) int __stdcall GetWindowTextW(HWND hwnd, WCHAR *buf, int max);
__declspec(dllimport) int __stdcall GetWindowTextLengthA(HWND hwnd);

#define WM_CREATE 0x0001
#define WM_DESTROY 0x0002
#define WM_SETTEXT 0x000C
#define WM_CLOSE 0x0010
#define WM_QUIT 0x0012
#define WM_NCCREATE 0x0081
#define WM_NCDESTROY 0x0082
#define WM_USER 0x0400
#define GWLP_USERDATA (-21)
#define WS_CHILD 0x40000000
#define WS_VISIBLE 0x10000000
#define PM_NOREMOVE 0
#define PM_REMOVE 1
#define SW_SHOW 5
#define ERROR_INVALID_WINDOW_HANDLE 1400
#define ERROR_CLASS_ALREADY_EXISTS 1410
#define ERROR_CLASS_HAS_WINDOWS 1412
#define ERROR_INVALID_INDEX 1413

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

static int same(const char *a, const char *b, unsigned n) {
    for (unsigned i = 0; i < n; i++) if (a[i] != b[i]) return 0;
    return 1;
}

/* What the window procedures saw, in order. */
static struct { HWND hwnd; UINT message; } seen[64];
static unsigned seen_count;
static void saw(HWND hwnd, UINT message) {
    if (seen_count < 64) { seen[seen_count].hwnd = hwnd; seen[seen_count].message = message; seen_count++; }
}
static int seen_at(unsigned i, HWND hwnd, UINT message) {
    return i < seen_count && seen[i].hwnd == hwnd && seen[i].message == message;
}

static int cookie;
static void *create_params_seen;
static int fail_create; /* WM_CREATE returns -1 while set */
static int nccreate_name_ok;

static LRESULT __stdcall main_proc(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    switch (message) {
    case WM_NCCREATE:
    case WM_CREATE:
    case WM_DESTROY:
    case WM_NCDESTROY:
    case WM_SETTEXT:
        saw(hwnd, message);
        break;
    }
    switch (message) {
    case WM_CREATE: {
        const CREATESTRUCT *cs = (const CREATESTRUCT *)l;
        create_params_seen = cs->lpCreateParams;
        SetWindowLongPtrA(hwnd, GWLP_USERDATA, (int64_t)cs->lpCreateParams);
        return fail_create ? -1 : 0;
    }
    case WM_DESTROY:
        if (GetWindowLongPtrA(hwnd, GWLP_USERDATA) == (int64_t)&cookie) PostQuitMessage(42);
        return 0;
    case WM_USER + 1:
        return (LRESULT)(w + (WPARAM)l);
    case WM_USER + 2:
    case WM_USER + 4:
        saw(hwnd, message);
        return 0;
    case WM_USER + 9:
        /* The fixture's own exit, from inside a window procedure. */
        ExitProcess(first_failed);
        return 0;
    }
    return DefWindowProcA(hwnd, message, w, l);
}

/* A Unicode window's procedure: its CREATESTRUCT's name is wide even
 * when an ANSI function created it. */
static LRESULT __stdcall wide_proc(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    if (message == WM_NCCREATE) {
        const WCHAR *name = (const WCHAR *)((const CREATESTRUCT *)l)->lpszName;
        nccreate_name_ok = name && name[0] == 'W' && name[1] == 'i' && name[2] == 'd' && name[3] == 'e' && name[4] == 0;
    }
    return DefWindowProcW(hwnd, message, w, l);
}

static HWND target;
static DWORD __stdcall poster(void *param) {
    (void)param;
    Sleep(20); /* so the main thread is already waiting */
    PostMessageA(target, WM_USER + 4, 0, 0);
    return 0;
}

static WNDCLASSEX wc, wcw;
static const WCHAR wide_class[] = {'T', 'q', 'W', 'i', 'd', 'e', 0};

unsigned entry(void) {
    char buf[32];
    WCHAR wbuf[32];
    MSG msg;

    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = main_proc;
    wc.cbWndExtra = 16;
    wc.lpszClassName = "TqMain";
    ATOM atom = RegisterClassExA(&wc);
    check(atom >= 0xC000, 0);
    SetLastError(0);
    check(RegisterClassExA(&wc) == 0 && GetLastError() == ERROR_CLASS_ALREADY_EXISTS, 1);

    HWND hwnd = CreateWindowExA(0, "tqmain", "Hello", 0, 10, 20, 300, 200, 0, 0, 0, &cookie);
    check(hwnd != 0 && IsWindow(hwnd), 2);
    check(seen_at(0, hwnd, WM_NCCREATE) && seen_at(1, hwnd, WM_CREATE) && create_params_seen == &cookie, 3);
    check(GetWindowTextA(hwnd, buf, sizeof buf) == 5 && same(buf, "Hello", 6), 4);
    check(GetWindowLongPtrA(hwnd, GWLP_USERDATA) == (int64_t)&cookie, 5);

    check(SetWindowTextA(hwnd, "World") && seen_at(2, hwnd, WM_SETTEXT) && GetWindowTextLengthA(hwnd) == 5, 6);
    check(GetWindowTextA(hwnd, buf, 3) == 2 && same(buf, "Wo", 3), 7); /* truncated, terminated */

    check(SetWindowLongPtrA(hwnd, 8, 0x1234) == 0 && GetWindowLongPtrA(hwnd, 8) == 0x1234, 8);
    SetLastError(0);
    check(GetWindowLongPtrA(hwnd, 9) == 0 && GetLastError() == ERROR_INVALID_INDEX, 9);

    check(SendMessageA(hwnd, WM_USER + 1, 2, 3) == 5, 10);

    check(!ShowWindow(hwnd, SW_SHOW) && ShowWindow(hwnd, SW_SHOW) &&
              (GetWindowLongPtrA(hwnd, -16) & WS_VISIBLE),
          11);
    /* Shown, it needs painting: WM_PAINT would come before anything below
     * finds an empty queue. UpdateWindow paints it now (DefWindowProc
     * validates it). */
    UpdateWindow(hwnd);

    /* Posted messages wait in the queue; PM_NOREMOVE leaves them there. */
    PostMessageA(hwnd, WM_USER + 2, 7, 8);
    PostMessageA(0, WM_USER + 3, 0, 0); /* to the thread itself */
    check(PeekMessageA(&msg, 0, 0, 0, PM_NOREMOVE) && msg.hwnd == hwnd && msg.message == WM_USER + 2 &&
              msg.wParam == 7 && msg.lParam == 8,
          12);
    check(GetMessageA(&msg, 0, 0, 0) == 1 && msg.message == WM_USER + 2, 13);
    TranslateMessage(&msg);
    DispatchMessageA(&msg);
    check(seen_at(3, hwnd, WM_USER + 2), 14);
    check(GetMessageA(&msg, 0, 0, 0) == 1 && msg.hwnd == 0 && msg.message == WM_USER + 3, 15);
    check(!PeekMessageA(&msg, 0, 0, 0, PM_REMOVE), 16);

    /* Another thread's post wakes a GetMessage that is already waiting. */
    target = hwnd;
    DWORD tid;
    check(CreateThread(0, 0, poster, 0, 0, &tid) != 0, 17);
    check(GetMessageA(&msg, 0, 0, 0) == 1 && msg.message == WM_USER + 4, 18);
    DispatchMessageA(&msg);

    /* A parent and its child: WM_DESTROY parent first, WM_NCDESTROY child first. */
    HWND parent = CreateWindowExA(0, "TqMain", 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    HWND child = CreateWindowExA(0, "TqMain", 0, WS_CHILD, 0, 0, 0, 0, parent, (HANDLE)1, 0, 0);
    check(parent && child, 19);
    unsigned mark = seen_count;
    check(DestroyWindow(parent) && !IsWindow(parent) && !IsWindow(child), 20);
    check(seen_at(mark, parent, WM_DESTROY) && seen_at(mark + 1, child, WM_DESTROY) &&
              seen_at(mark + 2, child, WM_NCDESTROY) && seen_at(mark + 3, parent, WM_NCDESTROY),
          21);
    SetLastError(0);
    check(!DestroyWindow(parent) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE, 22);

    /* WM_CREATE returning -1 fails the creation and destroys the window. */
    fail_create = 1;
    mark = seen_count;
    check(CreateWindowExA(0, "TqMain", 0, 0, 0, 0, 0, 0, 0, 0, 0, 0) == 0, 23);
    check(seen_at(mark + 2, seen[mark].hwnd, WM_DESTROY) && seen_at(mark + 3, seen[mark].hwnd, WM_NCDESTROY) &&
              !IsWindow(seen[mark].hwnd),
          24);
    fail_create = 0;

    /* An ANSI caller and a Unicode window. */
    wcw.cbSize = sizeof wcw;
    wcw.lpfnWndProc = wide_proc;
    wcw.lpszClassName = wide_class;
    check(RegisterClassExW(&wcw) != 0, 25);
    HWND wide = CreateWindowExA(0, "TqWide", "Wide", 0, 0, 0, 0, 0, 0, 0, 0, 0);
    check(wide && nccreate_name_ok, 26);
    check(GetWindowTextA(wide, buf, sizeof buf) == 4 && same(buf, "Wide", 5), 27);
    check(GetWindowTextW(wide, wbuf, 32) == 4 && wbuf[0] == 'W' && wbuf[3] == 'e' && wbuf[4] == 0, 28);
    check(SetWindowTextA(wide, "Both") && GetWindowTextW(wide, wbuf, 32) == 4 && wbuf[0] == 'B', 29);

    /* WM_CLOSE: DefWindowProc destroys; WM_DESTROY posts the quit. */
    SetLastError(0);
    check(!UnregisterClassA("TqMain", 0) && GetLastError() == ERROR_CLASS_HAS_WINDOWS, 30);
    SendMessageA(hwnd, WM_CLOSE, 0, 0);
    check(!IsWindow(hwnd), 31);
    check(GetMessageA(&msg, 0, 0, 0) == 0 && msg.message == WM_QUIT && msg.wParam == 42, 32);
    check(UnregisterClassA("TqMain", 0), 33);

    /* The exit, from inside a window procedure; nothing after it runs. */
    wc.lpszClassName = "TqExit";
    RegisterClassExA(&wc);
    HWND last = CreateWindowExA(0, "TqExit", 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    SendMessageA(last, WM_USER + 9, 0, 0);
    return 0xFFFF;
}
