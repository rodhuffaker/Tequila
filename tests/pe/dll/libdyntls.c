#include <windows.h>
static void NTAPI tls_callback(void *, DWORD, void *) __attribute__((unused));
#ifdef INVALID_CALLBACK
extern int tls_value;
const PIMAGE_TLS_CALLBACK tls_callbacks[] = { (PIMAGE_TLS_CALLBACK)&tls_value, 0 };
#else
const PIMAGE_TLS_CALLBACK tls_callbacks[] = { tls_callback, 0 };
#endif
#include "tls_fixture.h"
static volatile unsigned process_attach, thread_attach, thread_detach;
static int valid;
static void NTAPI tls_callback(void *base, DWORD reason, void *reserved) {
    if (reason == DLL_PROCESS_ATTACH) {
        char *tail = tls_block() + (tls_end - tls_start);
        valid = TLS_VALUE == 5 && GetModuleHandleA(SELF_NAME) == base && !reserved;
        for (unsigned i = 0; i < 16; ++i) if (tail[i]) valid = 0;
        TLS_VALUE = 11;
        ++process_attach;
    } else if (reason == DLL_THREAD_ATTACH) {
        if (TLS_VALUE != 5) valid = 0;
        TLS_VALUE = 21;
        ++thread_attach;
    } else if (reason == DLL_THREAD_DETACH) {
        ++thread_detach;
    }
    Sleep(0); /* Observable callback execution, including process detach. */
}
__declspec(dllexport) int tls_get(void) { return TLS_VALUE; }
__declspec(dllexport) void tls_set(int value) { TLS_VALUE = value; }
__declspec(dllexport) unsigned tls_status(void) {
    return valid && process_attach == 1 && thread_attach == 1 && thread_detach == 2;
}
BOOL WINAPI DllMain(HINSTANCE base, DWORD reason, LPVOID reserved) {
    (void)base; (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
#ifdef FAIL_ATTACH
        return FALSE;
#else
        return valid && process_attach == 1 && TLS_VALUE == 11;
#endif
    }
    return TRUE;
}
