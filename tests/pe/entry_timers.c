/*
 * Exercises timers through user32: a window timer's WM_TIMER (id in
 * wParam, arriving at its interval), a thread timer whose TIMERPROC
 * DispatchMessage calls, restarting and killing timers, clamping a zero
 * interval, MsgWaitForMultipleObjects and WaitMessage waking for a timer,
 * and a forged WM_TIMER that must not call the procedure it names. Exits
 * with 0 if every check held, else 1 + the first that did not (each
 * failure is also named on standard error).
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
typedef uint64_t UINT_PTR;
typedef unsigned short ATOM;
typedef LRESULT(__stdcall *WNDPROC)(HWND, UINT, WPARAM, LPARAM);
typedef void(__stdcall *TIMERPROC)(HWND, UINT, UINT_PTR, DWORD);

typedef struct {
    UINT cbSize, style;
    WNDPROC lpfnWndProc;
    int cbClsExtra, cbWndExtra;
    HANDLE hInstance, hIcon, hCursor, hbrBackground;
    const char *lpszMenuName, *lpszClassName;
    HANDLE hIconSm;
} WNDCLASSEXA;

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
__declspec(dllimport) DWORD __stdcall GetTickCount(void);
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);

__declspec(dllimport) ATOM __stdcall RegisterClassExA(const WNDCLASSEXA *wc);
__declspec(dllimport) HWND __stdcall CreateWindowExA(DWORD ex, const char *cls, const char *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) void __stdcall PostQuitMessage(int code);
__declspec(dllimport) BOOL __stdcall PostMessageA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) BOOL __stdcall GetMessageA(MSG *msg, HWND hwnd, UINT min, UINT max);
__declspec(dllimport) BOOL __stdcall PeekMessageA(MSG *msg, HWND hwnd, UINT min, UINT max, UINT remove);
__declspec(dllimport) LRESULT __stdcall DispatchMessageA(const MSG *msg);
__declspec(dllimport) BOOL __stdcall WaitMessage(void);
__declspec(dllimport) DWORD __stdcall MsgWaitForMultipleObjects(DWORD n, const HANDLE *h, BOOL all, DWORD ms, DWORD mask);
__declspec(dllimport) UINT_PTR __stdcall SetTimer(HWND hwnd, UINT_PTR id, UINT elapse, TIMERPROC proc);
__declspec(dllimport) BOOL __stdcall KillTimer(HWND hwnd, UINT_PTR id);

#define WM_TIMER 0x0113
#define WS_POPUP 0x80000000
#define PM_REMOVE 1
#define QS_ALLINPUT 0x04FF
#define WAIT_OBJECT_0 0
#define ERROR_INVALID_WINDOW_HANDLE 1400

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

static HWND hwnd;
static int window_ticks, proc_calls, forged_calls;
static DWORD tick_times[3];
static UINT_PTR thread_timer;
static int proc_args_ok = 1;

static void __stdcall on_timer(HWND h, UINT message, UINT_PTR id, DWORD time) {
    if (h != 0 || message != WM_TIMER || id != thread_timer || time == 0) proc_args_ok = 0;
    proc_calls++;
}

static void __stdcall forged(HWND h, UINT message, UINT_PTR id, DWORD time) {
    (void)h; (void)message; (void)id; (void)time;
    forged_calls++;
}

static LRESULT __stdcall proc(HWND h, UINT message, WPARAM w, LPARAM l) {
    if (message == WM_TIMER && w == 1) {
        if (window_ticks < 3) tick_times[window_ticks] = GetTickCount();
        window_ticks++;
        return 0;
    }
    return DefWindowProcA(h, message, w, l);
}

static WNDCLASSEXA wc;

unsigned entry(void) {
    MSG msg;
    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = proc;
    wc.lpszClassName = "TqTimers";
    RegisterClassExA(&wc);
    hwnd = CreateWindowExA(0, "TqTimers", 0, WS_POPUP, 0, 0, 10, 10, 0, 0, 0, 0);

    check(SetTimer(hwnd, 1, 30, 0) == 1, 0);
    thread_timer = SetTimer(0, 0, 20, on_timer);
    check(thread_timer != 0 && thread_timer != 1, 1);
    SetLastError(0);
    check(SetTimer((HWND)0x9999, 1, 10, 0) == 0 && GetLastError() == ERROR_INVALID_WINDOW_HANDLE, 2);

    /* Nothing is due yet. */
    check(!PeekMessageA(&msg, 0, 0, 0, PM_REMOVE), 3);

    /* Run until the window timer has fired three times. */
    while (window_ticks < 3 && GetMessageA(&msg, 0, 0, 0) > 0) {
        if (msg.message == WM_TIMER && msg.hwnd == hwnd && (msg.wParam != 1 || msg.lParam != 0)) check(0, 4);
        DispatchMessageA(&msg);
    }
    DWORD span = tick_times[2] - tick_times[0];
    check(span >= 55 && span < 2000, 5); /* two 30 ms intervals, give or take */
    check(proc_calls >= 2 && proc_args_ok, 6);

    /* Killing stops them; killing again finds nothing. */
    check(KillTimer(hwnd, 1) && KillTimer(0, thread_timer), 7);
    check(!KillTimer(hwnd, 1), 8);
    int ticks = window_ticks, calls = proc_calls;
    DWORD until = GetTickCount() + 80;
    while (GetTickCount() < until)
        while (PeekMessageA(&msg, 0, 0, 0, PM_REMOVE)) DispatchMessageA(&msg);
    check(window_ticks == ticks && proc_calls == calls, 9);

    /* A queue wait wakes for a timer, long before its own timeout. */
    SetTimer(hwnd, 1, 30, 0);
    DWORD start = GetTickCount();
    check(MsgWaitForMultipleObjects(0, 0, 0, 5000, QS_ALLINPUT) == WAIT_OBJECT_0, 10);
    check(GetTickCount() - start < 1000, 11);
    check(PeekMessageA(&msg, 0, 0, 0, PM_REMOVE) && msg.message == WM_TIMER, 12);
    start = GetTickCount();
    check(WaitMessage() && GetTickCount() - start < 1000, 13);
    KillTimer(hwnd, 1);

    /* A zero interval is clamped to 10 ms, and it still fires. */
    SetTimer(hwnd, 2, 0, 0);
    check(GetMessageA(&msg, 0, 0, 0) && msg.message == WM_TIMER && msg.wParam == 2, 14);
    KillTimer(hwnd, 2);

    /* A WM_TIMER posted by hand, naming a procedure no timer has, calls
     * nothing. */
    PostMessageA(hwnd, WM_TIMER, 99, (LPARAM)forged);
    check(PeekMessageA(&msg, 0, 0, 0, PM_REMOVE) && msg.message == WM_TIMER, 15);
    DispatchMessageA(&msg);
    check(forged_calls == 0, 16);

    ExitProcess(first_failed);
    return 0xFFFF;
}
