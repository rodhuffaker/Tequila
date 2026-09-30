#include <windows.h>
static void NTAPI tls_callback(void *, DWORD, void *);
const PIMAGE_TLS_CALLBACK tls_callbacks[] = { tls_callback, 0 };
#include "tls_fixture.h"
#ifndef LEAF
__declspec(dllimport) int notify_dep(void);
#else
__declspec(dllexport) int notify_dep(void) { return 7; }
#endif
static unsigned attached, detached, bad;
static void NTAPI tls_callback(void *base, DWORD reason, void *reserved) {
    (void)base;
    if (reason == DLL_PROCESS_ATTACH) TLS_VALUE = 11;
    if (reason == DLL_THREAD_ATTACH) {
        if (TLS_VALUE != 5 || reserved) bad = 1;
        TLS_VALUE = 21;
    }
    if (reason == DLL_THREAD_DETACH && TLS_VALUE != 77) bad = 2;
    if (reason == DLL_PROCESS_DETACH) {
        if (TLS_VALUE != 11) bad = 3;
        /* Shutdown imports must execute past the first call, on return and
         * ExitProcess paths alike. Distinct markers expose all callbacks. */
        SetLastError(8000 + NOTIFY_ID);
        Sleep(0);
        SetLastError(TLS_VALUE == 11 && ((NOTIFY_ID == 4) == !reserved) ? 9000 + NOTIFY_ID : 0xffff);
    }
}
__declspec(dllexport) unsigned notify_status(void) { return bad ? 0xffffffffu : attached * 10 + detached; }
__declspec(dllexport) void notify_set(int value) { TLS_VALUE = value; }
BOOL WINAPI DllMain(HINSTANCE base, DWORD reason, LPVOID reserved) {
    if (GetModuleHandleA(SELF_NAME) != base) bad = 4;
#ifndef LEAF
    if (notify_dep() != 7) bad = 5;
#endif
    if (reason == DLL_THREAD_ATTACH) {
        if (TLS_VALUE != 21 || reserved) bad = 6;
        if (NOTIFY_ID == 3 && (FreeLibrary(base) || GetLastError() != ERROR_INVALID_HANDLE)) bad = 9;
        ++attached;
        return FALSE; /* Ignored for thread notifications. */
    }
    if (reason == DLL_THREAD_DETACH) {
        if (TLS_VALUE != 77 || reserved) bad = 7;
        ++detached;
        return FALSE;
    }
    if (reason == DLL_PROCESS_DETACH) {
        if (TLS_VALUE != 11) bad = 8;
        SetLastError(6000 + NOTIFY_ID);
        Sleep(0);
        SetLastError(TLS_VALUE == 11 && ((NOTIFY_ID == 4) == !reserved) ? 7000 + NOTIFY_ID : 0xffff);
        return FALSE;
    }
    return reason != DLL_PROCESS_ATTACH || TLS_VALUE == 11;
}
