/* Critical sections (TQ69): InitializeCriticalSection, EnterCriticalSection,
 * TryEnterCriticalSection, LeaveCriticalSection, DeleteCriticalSection.
 * Checks recursive ownership by the same thread, that another thread sees it
 * held (TryEnter fails) and free (TryEnter succeeds) correctly, and that a
 * genuinely contended EnterCriticalSection blocks until the owner leaves and
 * then wakes. Returns 0 if every check passes, else 1 + the line of the
 * first that failed (also named on standard error, as entry_threads.c does).
 */
#include <stdint.h>

typedef void *HANDLE;
typedef unsigned DWORD;
typedef int BOOL;
typedef DWORD(__stdcall *THREAD_PROC)(void *);
typedef struct { unsigned char opaque[40]; } CRITICAL_SECTION;

__declspec(dllimport) void __stdcall InitializeCriticalSection(CRITICAL_SECTION *);
__declspec(dllimport) void __stdcall EnterCriticalSection(CRITICAL_SECTION *);
__declspec(dllimport) BOOL __stdcall TryEnterCriticalSection(CRITICAL_SECTION *);
__declspec(dllimport) void __stdcall LeaveCriticalSection(CRITICAL_SECTION *);
__declspec(dllimport) void __stdcall DeleteCriticalSection(CRITICAL_SECTION *);
__declspec(dllimport) HANDLE __stdcall CreateThread(void *attrs, uint64_t stack, THREAD_PROC start, void *param, DWORD flags, DWORD *id);
__declspec(dllimport) DWORD __stdcall WaitForSingleObject(HANDLE h, DWORD ms);
__declspec(dllimport) BOOL __stdcall CloseHandle(HANDLE h);
__declspec(dllimport) void __stdcall Sleep(DWORD ms);
__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);

#define INFINITE 0xFFFFFFFFu
#define WAIT_TIMEOUT 0x102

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

static CRITICAL_SECTION g_cs;
static volatile int g_worker_flag;

static DWORD __stdcall t_try_while_held(void *p) {
    (void)p;
    g_worker_flag = TryEnterCriticalSection(&g_cs) ? 1 : 0;
    if (g_worker_flag) LeaveCriticalSection(&g_cs);
    return 0;
}
static DWORD __stdcall t_try_while_free(void *p) {
    (void)p;
    g_worker_flag = TryEnterCriticalSection(&g_cs) ? 1 : 0;
    if (g_worker_flag) LeaveCriticalSection(&g_cs);
    return 0;
}
static DWORD __stdcall t_contend(void *p) {
    (void)p;
    check(!TryEnterCriticalSection(&g_cs), 12);    /* the main thread holds it */
    EnterCriticalSection(&g_cs);                   /* blocks until it leaves */
    g_worker_flag = 1;
    LeaveCriticalSection(&g_cs);
    return 0;
}

unsigned entry(void) {
    InitializeCriticalSection(&g_cs);

    /* --- basic enter/leave --- */
    EnterCriticalSection(&g_cs);
    LeaveCriticalSection(&g_cs);

    /* --- recursive ownership: a second, non-blocking entry by the same
     * thread succeeds; after one leave it is still held (a second thread's
     * TryEnter still fails); after the second leave it is free. --- */
    EnterCriticalSection(&g_cs);
    check(TryEnterCriticalSection(&g_cs) != 0, 1);   /* recursive: same thread */
    LeaveCriticalSection(&g_cs);                     /* back to one level */

    g_worker_flag = -1;
    HANDLE t = CreateThread(0, 0, t_try_while_held, 0, 0, 0);
    check(t != 0, 2);
    check(WaitForSingleObject(t, 5000) == 0, 3);
    check(g_worker_flag == 0, 4);                    /* still held: the outer level */
    CloseHandle(t);

    LeaveCriticalSection(&g_cs);                      /* fully released now */

    g_worker_flag = -1;
    t = CreateThread(0, 0, t_try_while_free, 0, 0, 0);
    check(t != 0, 5);
    check(WaitForSingleObject(t, 5000) == 0, 6);
    check(g_worker_flag == 1, 7);                     /* free: another thread can take it */
    CloseHandle(t);

    /* --- real contention: the main thread holds it, a second thread blocks
     * in EnterCriticalSection until the main thread leaves, then wakes. --- */
    EnterCriticalSection(&g_cs);
    g_worker_flag = 0;
    t = CreateThread(0, 0, t_contend, 0, 0, 0);
    check(t != 0, 8);
    Sleep(60); /* long enough for the worker to reach its blocking Enter */
    check(g_worker_flag == 0, 9); /* not yet: the main thread still holds it */
    LeaveCriticalSection(&g_cs);
    check(WaitForSingleObject(t, 5000) == 0, 10);   /* wakes once released */
    check(g_worker_flag == 1, 11);
    CloseHandle(t);

    DeleteCriticalSection(&g_cs);

    ExitProcess(first_failed);
    return 0xFFFF;
}
