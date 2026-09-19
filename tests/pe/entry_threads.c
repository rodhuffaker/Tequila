/*
 * Exercises threads, waits, mutexes, semaphores, events, thread-local
 * storage and per-thread state through kernel32, and exits with 0 if every
 * check held, else 1 + the number of the first that did not (each failure is
 * also named on standard error). The races it is built to expose are real
 * ones: a mutex that is not exclusive, a wait-for-all that consumes a signal
 * early, or a last-error shared between threads make a check fail.
 */
#include <stdint.h>

typedef void *HANDLE;
typedef unsigned DWORD;
typedef int BOOL;
typedef uint64_t ULONGLONG;
typedef const unsigned short *LPCWSTR;
typedef DWORD(__stdcall *THREAD_PROC)(void *);

__declspec(dllimport) HANDLE __stdcall CreateThread(void *attrs, uint64_t stack, THREAD_PROC start, void *param, DWORD flags, DWORD *id);
__declspec(dllimport) void __stdcall ExitThread(DWORD code);
__declspec(dllimport) DWORD __stdcall ResumeThread(HANDLE h);
__declspec(dllimport) BOOL __stdcall GetExitCodeThread(HANDLE h, DWORD *code);
__declspec(dllimport) DWORD __stdcall GetCurrentThreadId(void);
__declspec(dllimport) HANDLE __stdcall GetCurrentProcess(void);
__declspec(dllimport) DWORD __stdcall WaitForSingleObject(HANDLE h, DWORD ms);
__declspec(dllimport) DWORD __stdcall WaitForMultipleObjects(DWORD n, const HANDLE *h, BOOL all, DWORD ms);
__declspec(dllimport) HANDLE __stdcall CreateEventW(void *attrs, BOOL manual, BOOL initial, LPCWSTR name);
__declspec(dllimport) BOOL __stdcall SetEvent(HANDLE h);
__declspec(dllimport) HANDLE __stdcall CreateMutexW(void *attrs, BOOL owner, LPCWSTR name);
__declspec(dllimport) BOOL __stdcall ReleaseMutex(HANDLE h);
__declspec(dllimport) HANDLE __stdcall CreateSemaphoreW(void *attrs, int32_t initial, int32_t max, LPCWSTR name);
__declspec(dllimport) BOOL __stdcall ReleaseSemaphore(HANDLE h, int32_t n, int32_t *previous);
__declspec(dllimport) BOOL __stdcall DuplicateHandle(HANDLE sp, HANDLE s, HANDLE tp, HANDLE *t, DWORD access, BOOL inherit, DWORD options);
__declspec(dllimport) BOOL __stdcall CloseHandle(HANDLE h);
__declspec(dllimport) void __stdcall Sleep(DWORD ms);
__declspec(dllimport) ULONGLONG __stdcall GetTickCount64(void);
__declspec(dllimport) DWORD __stdcall TlsAlloc(void);
__declspec(dllimport) BOOL __stdcall TlsFree(DWORD index);
__declspec(dllimport) void *__stdcall TlsGetValue(DWORD index);
__declspec(dllimport) BOOL __stdcall TlsSetValue(DWORD index, void *value);
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);
__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);

#define W(s) ((LPCWSTR)u##s)
#define INFINITE 0xFFFFFFFFu
#define WAIT_TIMEOUT 0x102
#define WAIT_FAILED 0xFFFFFFFFu
#define CREATE_SUSPENDED 4
#define DUPLICATE_SAME_ACCESS 2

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
static int last_is(DWORD code) { return GetLastError() == code; }

static HANDLE spawn(THREAD_PROC f, void *param, DWORD flags, DWORD *id) { return CreateThread(0, 0, f, param, flags, id); }
static DWORD join(HANDLE h) { return WaitForSingleObject(h, INFINITE); }

static volatile uint64_t result;
static volatile DWORD seen_id;
static volatile int marker[2];
static volatile int flag;
static volatile DWORD counter;
static volatile DWORD error_seen;
static volatile uintptr_t tls_seen[3];
static HANDLE g_mutex, g_ping, g_pong, g_sem, g_event_a, g_event_b;
static DWORD g_tls;

/* ---- thread routines ---- */
static DWORD __stdcall t_basic(void *p) {
    result = (uint64_t)(uintptr_t)p * 2;
    seen_id = GetCurrentThreadId();
    return 1234;
}
static DWORD __stdcall t_wait_event(void *p) {
    WaitForSingleObject((HANDLE)p, INFINITE);
    return 7;
}
static DWORD __stdcall t_increment(void *p) {
    (void)p;
    for (int i = 0; i < 1500; i++) {
        WaitForSingleObject(g_mutex, INFINITE);
        DWORD v = counter; /* deliberately not atomic: safe only under the mutex */
        counter = v + 1;
        ReleaseMutex(g_mutex);
    }
    return 0;
}
static DWORD __stdcall t_pong(void *p) {
    (void)p;
    for (int i = 0; i < 200; i++) {
        WaitForSingleObject(g_ping, INFINITE);
        counter++;
        SetEvent(g_pong);
    }
    return 0;
}
static DWORD __stdcall t_produce(void *p) {
    (void)p;
    for (int i = 0; i < 5; i++) ReleaseSemaphore(g_sem, 1, 0);
    return 0;
}
static DWORD __stdcall t_set_b(void *p) {
    (void)p;
    Sleep(30);
    SetEvent(g_event_b);
    return 0;
}
static DWORD __stdcall t_set_a_then_b(void *p) {
    (void)p;
    Sleep(20);
    SetEvent(g_event_a);
    Sleep(50);
    SetEvent(g_event_b);
    return 0;
}
static DWORD __stdcall t_abandon(void *p) {
    (void)p;
    WaitForSingleObject(g_mutex, INFINITE); /* takes it and ends without releasing */
    return 0;
}
static DWORD __stdcall t_set_flag(void *p) {
    (void)p;
    flag = 1;
    return 0;
}
static DWORD __stdcall t_last_error(void *p) {
    (void)p;
    SetLastError(77);
    Sleep(10); /* another thread runs meanwhile and sets its own */
    error_seen = GetLastError();
    return 0;
}
static DWORD __stdcall t_tls(void *p) {
    (void)p;
    tls_seen[0] = (uintptr_t)TlsGetValue(g_tls); /* a new thread sees zero */
    TlsSetValue(g_tls, (void *)222);
    tls_seen[1] = (uintptr_t)TlsGetValue(g_tls);
    return 0;
}
static __attribute__((noinline)) void deep(int depth) {
    volatile int pad[4];
    pad[0] = depth;
    (void)pad[0];
    if (depth == 0) {
        marker[0] = 1;
        ExitThread(55);
        marker[1] = 2;
    } else {
        deep(depth - 1);
    }
}
static DWORD __stdcall t_exit_deep(void *p) {
    (void)p;
    deep(6);
    marker[1] = 3;
    return 99;
}
static volatile DWORD ids[64];
static DWORD __stdcall t_record_id(void *p) {
    ids[(uintptr_t)p] = GetCurrentThreadId();
    return (DWORD)(uintptr_t)p;
}

unsigned entry(void) {
    HANDLE cp = GetCurrentProcess();
    DWORD code = 0, tid = 0;

    /* --- a thread runs, gets its argument, has its own id and an exit code --- */
    HANDLE t = spawn(t_basic, (void *)21, 0, &tid);
    check(t != 0 && tid != 0 && tid != GetCurrentThreadId() && tid % 4 == 0, 0);
    check(join(t) == 0 && result == 42, 1);
    check(seen_id == tid, 2);
    check(GetExitCodeThread(t, &code) && code == 1234, 3);
    check(WaitForSingleObject(t, 0) == 0, 4); /* an ended thread stays signaled */
    CloseHandle(t);

    /* --- an unfinished thread reports STILL_ACTIVE --- */
    g_event_a = CreateEventW(0, 1, 0, 0);
    t = spawn(t_wait_event, g_event_a, 0, 0);
    check(GetExitCodeThread(t, &code) && code == 259, 5);
    check(WaitForSingleObject(t, 30) == WAIT_TIMEOUT, 6);
    SetEvent(g_event_a);
    check(join(t) == 0 && GetExitCodeThread(t, &code) && code == 7, 7);
    CloseHandle(t);
    CloseHandle(g_event_a);

    /* --- a mutex gives real mutual exclusion --- */
    g_mutex = CreateMutexW(0, 0, 0);
    HANDLE workers[8];
    counter = 0;
    for (int i = 0; i < 8; i++) workers[i] = spawn(t_increment, 0, 0, 0);
    check(WaitForMultipleObjects(8, workers, 1, INFINITE) == 0, 8);
    check(counter == 8 * 1500, 9);
    for (int i = 0; i < 8; i++) CloseHandle(workers[i]);

    /* --- ownership rules --- */
    SetLastError(0);
    check(!ReleaseMutex(g_mutex) && last_is(288), 10);               /* not owned by anyone */
    check(WaitForSingleObject(g_mutex, 0) == 0, 11);                 /* acquire */
    check(WaitForSingleObject(g_mutex, 0) == 0, 12);                 /* recursive */
    check(ReleaseMutex(g_mutex) && ReleaseMutex(g_mutex), 13);
    SetLastError(0);
    check(!ReleaseMutex(g_mutex) && last_is(288), 14);               /* fully released */

    /* --- a mutex abandoned by an exiting thread is reported once --- */
    t = spawn(t_abandon, 0, 0, 0);
    join(t);
    CloseHandle(t);
    check(WaitForSingleObject(g_mutex, 0) == 0x80, 15);              /* WAIT_ABANDONED_0 */
    ReleaseMutex(g_mutex);
    check(WaitForSingleObject(g_mutex, 0) == 0, 16);                 /* normal again */
    ReleaseMutex(g_mutex);
    CloseHandle(g_mutex);

    /* --- an auto-reset event hands off exactly one wait per signal --- */
    g_ping = CreateEventW(0, 0, 0, 0);
    g_pong = CreateEventW(0, 0, 0, 0);
    counter = 0;
    t = spawn(t_pong, 0, 0, 0);
    int ok = 1;
    for (int i = 0; i < 200; i++) {
        SetEvent(g_ping);
        ok &= WaitForSingleObject(g_pong, 5000) == 0;
    }
    check(ok && join(t) == 0 && counter == 200, 17);
    check(WaitForSingleObject(g_ping, 0) == WAIT_TIMEOUT, 18);       /* nothing left signaled */
    CloseHandle(t);

    /* --- semaphores --- */
    g_sem = CreateSemaphoreW(0, 0, 20, 0);
    HANDLE producers[4];
    for (int i = 0; i < 4; i++) producers[i] = spawn(t_produce, 0, 0, 0);
    int got = 0;
    for (int i = 0; i < 20; i++) got += WaitForSingleObject(g_sem, 5000) == 0;
    check(got == 20, 19);
    check(WaitForSingleObject(g_sem, 30) == WAIT_TIMEOUT, 20);
    WaitForMultipleObjects(4, producers, 1, INFINITE);
    for (int i = 0; i < 4; i++) CloseHandle(producers[i]);
    int32_t prev = -1;
    check(ReleaseSemaphore(g_sem, 3, &prev) && prev == 0, 21);
    SetLastError(0);
    check(!ReleaseSemaphore(g_sem, 18, &prev) && last_is(298), 22);  /* 3 + 18 > 20 */
    SetLastError(0);
    check(!ReleaseSemaphore(g_sem, 0, 0) && last_is(87), 23);
    SetLastError(0);
    check(CreateSemaphoreW(0, 5, 3, 0) == 0 && last_is(87), 24);
    CloseHandle(g_sem);

    /* --- wait-any and wait-all across threads --- */
    g_event_a = CreateEventW(0, 0, 0, 0);
    g_event_b = CreateEventW(0, 0, 0, 0);
    HANDLE both[2] = { g_event_a, g_event_b };
    t = spawn(t_set_b, 0, 0, 0);
    check(WaitForMultipleObjects(2, both, 0, 5000) == 1, 25);        /* the second was signaled */
    join(t);
    CloseHandle(t);
    check(WaitForMultipleObjects(2, both, 0, 30) == WAIT_TIMEOUT, 26);
    t = spawn(t_set_a_then_b, 0, 0, 0);
    /* a is set first, b 50 ms later: waiting for both must not return, or
     * consume a, until b is set. */
    check(WaitForMultipleObjects(2, both, 1, 5000) == 0, 27);
    join(t);
    CloseHandle(t);
    check(WaitForMultipleObjects(2, both, 0, 0) == WAIT_TIMEOUT, 28); /* both consumed together */
    SetLastError(0);
    check(WaitForMultipleObjects(0, both, 0, 0) == WAIT_FAILED && last_is(87), 29);
    SetLastError(0);
    check(WaitForMultipleObjects(65, both, 0, 0) == WAIT_FAILED && last_is(87), 30);
    HANDLE dup[2] = { g_event_a, g_event_a };
    SetLastError(0);
    check(WaitForMultipleObjects(2, dup, 1, 0) == WAIT_FAILED && last_is(87), 31);
    SetLastError(0);
    check(WaitForSingleObject((HANDLE)0x7FFF0, 0) == WAIT_FAILED && last_is(6), 32);

    /* --- waiting needs SYNCHRONIZE access --- */
    HANDLE modify_only = 0;
    check(DuplicateHandle(cp, g_event_a, cp, &modify_only, 2, 0, 0), 33);
    SetLastError(0);
    check(WaitForSingleObject(modify_only, 0) == WAIT_FAILED && last_is(5), 34);
    CloseHandle(modify_only);
    CloseHandle(g_event_a);
    CloseHandle(g_event_b);

    /* --- named objects share a namespace across types --- */
    HANDLE m1 = CreateMutexW(0, 0, W("tq_named"));
    SetLastError(0);
    HANDLE m2 = CreateMutexW(0, 0, W("tq_named"));
    check(m1 != 0 && m2 != 0 && m1 != m2 && last_is(183), 35);
    SetLastError(0);
    check(CreateEventW(0, 1, 0, W("tq_named")) == 0 && last_is(6), 36);
    CloseHandle(m1);
    CloseHandle(m2);

    /* --- threads created suspended --- */
    flag = 0;
    t = spawn(t_set_flag, 0, CREATE_SUSPENDED, 0);
    Sleep(60);
    check(flag == 0, 37);                                            /* it has not run */
    check(ResumeThread(t) == 1, 38);                                 /* the previous suspend count */
    check(join(t) == 0 && flag == 1, 39);
    check(ResumeThread(t) == 0, 40);                                 /* not suspended */
    CloseHandle(t);

    /* --- per-thread state: last error and TLS --- */
    SetLastError(5);
    error_seen = 0;
    t = spawn(t_last_error, 0, 0, 0);
    SetLastError(5);
    join(t);
    CloseHandle(t);
    check(error_seen == 77 && GetLastError() == 5, 41);             /* neither disturbed the other */
    g_tls = TlsAlloc();
    check(g_tls != 0xFFFFFFFFu, 42);
    check(TlsSetValue(g_tls, (void *)111) && TlsGetValue(g_tls) == (void *)111, 43);
    tls_seen[0] = tls_seen[1] = 0;
    t = spawn(t_tls, 0, 0, 0);
    join(t);
    CloseHandle(t);
    check(tls_seen[0] == 0 && tls_seen[1] == 222, 44);              /* its own slot value */
    check(TlsGetValue(g_tls) == (void *)111, 45);                    /* the main thread's is unchanged */
    SetLastError(99);
    check(TlsGetValue(g_tls) == (void *)111 && last_is(0), 46);      /* success clears last-error */
    check(TlsFree(g_tls), 47);
    SetLastError(0);
    check(TlsGetValue(g_tls) == 0 && last_is(87), 48);               /* a freed slot is invalid */

    /* --- ExitThread from deep frames --- */
    marker[0] = marker[1] = 0;
    t = spawn(t_exit_deep, 0, 0, 0);
    join(t);
    check(GetExitCodeThread(t, &code) && code == 55 && marker[0] == 1 && marker[1] == 0, 49);
    CloseHandle(t);

    /* --- sleeping takes time, and time is monotonic --- */
    ULONGLONG t0 = GetTickCount64();
    Sleep(60);
    ULONGLONG t1 = GetTickCount64();
    check(t1 >= t0 + 55 && t1 < t0 + 3000, 50);

    /* --- many short threads: distinct ids, all joined --- */
    HANDLE many[32];
    for (int i = 0; i < 32; i++) many[i] = spawn(t_record_id, (void *)(uintptr_t)i, 0, 0);
    check(WaitForMultipleObjects(32, many, 1, INFINITE) == 0, 51);
    int distinct = 1;
    for (int i = 0; i < 32; i++) {
        DWORD c = 0;
        distinct &= GetExitCodeThread(many[i], &c) && c == (DWORD)i;
        for (int j = 0; j < i; j++) distinct &= ids[i] != ids[j];
        distinct &= ids[i] != 0 && ids[i] != GetCurrentThreadId();
        CloseHandle(many[i]);
    }
    check(distinct, 52);

    ExitProcess(first_failed);
    return 0xFFFF;
}
