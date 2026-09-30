/* TQ84: TLS and detach visibility for a shared-dependency graph. */
#include <windows.h>
static void NTAPI tls_callback(void *, DWORD, void *);
const PIMAGE_TLS_CALLBACK tls_callbacks[] = { tls_callback, 0 };
#include "tls_fixture.h"
typedef void (*OBSERVER)(unsigned, unsigned, void *, int);
static OBSERVER observer;
#ifndef LEAF
__declspec(dllimport) int life_dep_value(void);
#endif
#ifdef LEAF
__declspec(dllexport) int life_dep_value(void) { return TLS_VALUE; }
#endif
__declspec(dllexport) int life_value(void) { return TLS_VALUE; }
__declspec(dllexport) void life_observe(OBSERVER value) { observer = value; }
static void NTAPI tls_callback(void *base, DWORD reason, void *reserved) {
    if (reason == DLL_PROCESS_ATTACH) TLS_VALUE = 11;
    if (reason == DLL_PROCESS_DETACH && observer)
        observer(LIFE_ID, 1, base, !reserved && TLS_VALUE == 11);
}
BOOL WINAPI DllMain(HINSTANCE base, DWORD reason, LPVOID reserved) {
    if (reason == DLL_PROCESS_ATTACH) {
#ifndef LEAF
        if (life_dep_value() != 11) return FALSE;
#endif
        return TLS_VALUE == 11;
    }
    if (reason == DLL_PROCESS_DETACH && observer) {
        int valid = !reserved && TLS_VALUE == 11 && GetModuleHandleA(SELF_NAME) == base;
#ifndef LEAF
        valid = valid && GetModuleHandleA("liblife_dep.dll") && life_dep_value() == 11;
#endif
        observer(LIFE_ID, 0, base, valid);
        return FALSE; /* Windows ignores the return value for detach. */
    }
    return TRUE;
}
