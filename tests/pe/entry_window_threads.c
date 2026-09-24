/*
 * Exercises messages between threads through user32: SendMessage to another
 * thread's window (run on that thread, answered back), two threads sending
 * to each other without deadlocking, ReplyMessage/InSendMessage,
 * SendMessageTimeout timing out, SendNotifyMessage, cross-thread window text
 * and DestroyWindow, MsgWaitForMultipleObjects and WaitMessage waking on
 * queue input, and a thread's windows being destroyed (and a sender blocked
 * on it released) when it ends. Exits with 0 if every check held, else 1 +
 * the first that did not (each failure is also named on standard error).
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
typedef DWORD(__stdcall *THREAD_PROC)(void *);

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
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);
__declspec(dllimport) HANDLE __stdcall CreateThread(void *attrs, uint64_t stack, THREAD_PROC start, void *param, DWORD flags, DWORD *id);
__declspec(dllimport) DWORD __stdcall GetCurrentThreadId(void);
__declspec(dllimport) void __stdcall Sleep(DWORD ms);
__declspec(dllimport) HANDLE __stdcall CreateEventA(void *attrs, BOOL manual, BOOL initial, const char *name);
__declspec(dllimport) BOOL __stdcall SetEvent(HANDLE h);
__declspec(dllimport) DWORD __stdcall WaitForSingleObject(HANDLE h, DWORD ms);

__declspec(dllimport) ATOM __stdcall RegisterClassExA(const WNDCLASSEXA *wc);
__declspec(dllimport) HWND __stdcall CreateWindowExA(DWORD ex, const char *cls, const char *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) BOOL __stdcall DestroyWindow(HWND hwnd);
__declspec(dllimport) BOOL __stdcall IsWindow(HWND hwnd);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) LRESULT __stdcall SendMessageA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) LRESULT __stdcall SendMessageTimeoutA(HWND, UINT, WPARAM, LPARAM, UINT flags, UINT timeout, uint64_t *result);
__declspec(dllimport) BOOL __stdcall SendNotifyMessageA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) BOOL __stdcall ReplyMessage(LRESULT result);
__declspec(dllimport) BOOL __stdcall InSendMessage(void);
__declspec(dllimport) BOOL __stdcall PostMessageA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) void __stdcall PostQuitMessage(int code);
__declspec(dllimport) BOOL __stdcall GetMessageA(MSG *msg, HWND hwnd, UINT min, UINT max);
__declspec(dllimport) BOOL __stdcall PeekMessageA(MSG *msg, HWND hwnd, UINT min, UINT max, UINT remove);
__declspec(dllimport) LRESULT __stdcall DispatchMessageA(const MSG *msg);
__declspec(dllimport) BOOL __stdcall WaitMessage(void);
__declspec(dllimport) DWORD __stdcall MsgWaitForMultipleObjects(DWORD n, const HANDLE *h, BOOL all, DWORD ms, DWORD mask);
__declspec(dllimport) DWORD __stdcall MsgWaitForMultipleObjectsEx(DWORD n, const HANDLE *h, DWORD ms, DWORD mask, DWORD flags);
__declspec(dllimport) BOOL __stdcall SetWindowTextA(HWND hwnd, const char *text);
__declspec(dllimport) int __stdcall GetWindowTextA(HWND hwnd, char *buf, int max);

#define WM_USER 0x0400
#define PM_NOREMOVE 0
#define PM_REMOVE 1
#define QS_ALLINPUT 0x04FF
#define MWMO_INPUTAVAILABLE 4
#define INFINITE 0xFFFFFFFFu
#define WAIT_OBJECT_0 0
#define WAIT_TIMEOUT 0x102
#define ERROR_ACCESS_DENIED 5
#define ERROR_TIMEOUT 1460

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

static HWND main_hwnd, worker_hwnd;
static DWORD main_tid, worker_tid;
static volatile DWORD ran_on;          /* thread that ran WM_USER+1 */
static volatile int in_send_seen;      /* InSendMessage inside a cross-thread send */
static volatile int notified;          /* WM_USER+6 arrived */
static HANDLE ready;

static LRESULT __stdcall proc(HWND hwnd, UINT message, WPARAM w, LPARAM l) {
    switch (message) {
    case WM_USER + 1:
        ran_on = GetCurrentThreadId();
        return (LRESULT)(w + (WPARAM)l);
    case WM_USER + 2:
        /* On the worker: send back to the main thread, which is itself
         * blocked sending to us. */
        return SendMessageA(main_hwnd, WM_USER + 3, 0, 0) + 1;
    case WM_USER + 3:
        return 10;
    case WM_USER + 4:
        ReplyMessage(77);
        in_send_seen = InSendMessage();
        return 5; /* ignored: already answered */
    case WM_USER + 5:
        Sleep(200);
        return 1;
    case WM_USER + 6:
        notified = 1;
        return 0;
    case WM_USER + 7:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(hwnd, message, w, l);
}

static DWORD __stdcall worker(void *param) {
    (void)param;
    worker_tid = GetCurrentThreadId();
    worker_hwnd = CreateWindowExA(0, "TqThreads", "worker", 0, 0, 0, 0, 0, 0, 0, 0, 0);
    SetEvent(ready);
    MSG msg;
    while (GetMessageA(&msg, 0, 0, 0) > 0) DispatchMessageA(&msg);
    return 0;
}

static DWORD __stdcall poster(void *param) {
    Sleep(20);
    PostMessageA((HWND)param, WM_USER + 8, 0, 0);
    return 0;
}

/* Creates a window, then ends without ever looking at its queue. */
static HWND silent_hwnd;
static DWORD __stdcall silent(void *param) {
    (void)param;
    silent_hwnd = CreateWindowExA(0, "TqThreads", 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    SetEvent(ready);
    Sleep(50);
    return 0;
}

static WNDCLASSEXA wc;

unsigned entry(void) {
    MSG msg;
    char buf[16];
    uint64_t result = 0;

    main_tid = GetCurrentThreadId();
    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = proc;
    wc.lpszClassName = "TqThreads";
    check(RegisterClassExA(&wc) != 0, 0);
    main_hwnd = CreateWindowExA(0, "TqThreads", "main", 0, 0, 0, 0, 0, 0, 0, 0, 0);
    ready = CreateEventA(0, 0, 0, 0);
    HANDLE worker_thread = CreateThread(0, 0, worker, 0, 0, 0);
    check(main_hwnd && worker_thread && WaitForSingleObject(ready, 5000) == 0 && worker_hwnd, 1);

    /* Run on the window's own thread, answered back here. */
    check(SendMessageA(worker_hwnd, WM_USER + 1, 2, 3) == 5 && ran_on == worker_tid, 2);
    check(SendMessageA(main_hwnd, WM_USER + 1, 4, 4) == 8 && ran_on == main_tid, 3);

    /* Each thread sends to the other: no deadlock. */
    check(SendMessageA(worker_hwnd, WM_USER + 2, 0, 0) == 11, 4);

    /* ReplyMessage answers early; InSendMessage knows it is inside one. */
    check(SendMessageA(worker_hwnd, WM_USER + 4, 0, 0) == 77, 5);
    Sleep(20);
    check(in_send_seen, 6);
    check(!InSendMessage() && !ReplyMessage(1), 7);

    /* A timeout gives up; the worker still finishes the message later. */
    SetLastError(0);
    check(SendMessageTimeoutA(worker_hwnd, WM_USER + 5, 0, 0, 0, 20, &result) == 0 && GetLastError() == ERROR_TIMEOUT,
          8);
    check(SendMessageTimeoutA(worker_hwnd, WM_USER + 1, 1, 1, 0, 5000, &result) && result == 2, 9);

    /* A notification returns at once and still arrives. */
    check(SendNotifyMessageA(worker_hwnd, WM_USER + 6, 0, 0), 10);
    check(SendMessageA(worker_hwnd, WM_USER + 1, 0, 0) == 0 && notified, 11); /* sent in order */

    /* Text across threads: set by sending, read directly. */
    check(SetWindowTextA(worker_hwnd, "changed") && GetWindowTextA(worker_hwnd, buf, sizeof buf) == 7, 12);
    SetLastError(0);
    check(!DestroyWindow(worker_hwnd) && GetLastError() == ERROR_ACCESS_DENIED, 13);

    /* MsgWaitForMultipleObjects wakes on new input, as index nCount. */
    HANDLE never = CreateEventA(0, 1, 0, 0);
    CreateThread(0, 0, poster, main_hwnd, 0, 0);
    check(MsgWaitForMultipleObjects(1, &never, 0, 5000, QS_ALLINPUT) == WAIT_OBJECT_0 + 1, 14);
    check(PeekMessageA(&msg, 0, 0, 0, PM_NOREMOVE) && msg.message == WM_USER + 8, 15);
    /* Still there, but no longer new; MWMO_INPUTAVAILABLE counts it anyway. */
    check(MsgWaitForMultipleObjects(1, &never, 0, 10, QS_ALLINPUT) == WAIT_TIMEOUT, 16);
    check(MsgWaitForMultipleObjectsEx(0, 0, 10, QS_ALLINPUT, MWMO_INPUTAVAILABLE) == WAIT_OBJECT_0, 17);
    check(PeekMessageA(&msg, 0, 0, 0, PM_REMOVE) && msg.message == WM_USER + 8, 18);

    /* WaitMessage returns once something new arrives. */
    CreateThread(0, 0, poster, main_hwnd, 0, 0);
    check(WaitMessage() && PeekMessageA(&msg, 0, 0, 0, PM_REMOVE) && msg.message == WM_USER + 8, 19);

    /* A thread that ends takes its windows with it. */
    PostMessageA(worker_hwnd, WM_USER + 7, 0, 0);
    check(WaitForSingleObject(worker_thread, 5000) == 0 && !IsWindow(worker_hwnd), 20);

    /* A sender blocked on a thread that ends without answering is released. */
    CreateThread(0, 0, silent, 0, 0, 0);
    check(WaitForSingleObject(ready, 5000) == 0 && silent_hwnd, 21);
    check(SendMessageA(silent_hwnd, WM_USER + 1, 1, 1) == 0 && !IsWindow(silent_hwnd), 22);

    ExitProcess(first_failed);
    return 0xFFFF;
}
