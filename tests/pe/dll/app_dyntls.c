#include <windows.h>
const PIMAGE_TLS_CALLBACK tls_callbacks[] = { 0 };
#include "tls_fixture.h"
static HANDLE ready, go;
static int (*get_value)(void);
static void (*set_value)(int);
static volatile unsigned worker_failure;
static DWORD WINAPI worker(void *existing) {
    if (existing) {
        SetEvent(ready);
        if (WaitForSingleObject(go, 5000) != WAIT_OBJECT_0) { worker_failure = 1; return 1; }
    }
    if (TLS_VALUE != 5 || get_value() != (existing ? 5 : 21)) worker_failure = 2;
    TLS_VALUE = 88;
    set_value(77);
    if (get_value() != 77) worker_failure = 3;
    return 0;
}
#define CHECK(c, code) do { if (!(c)) return code; } while (0)
unsigned entry(void) {
    CHECK(TLS_VALUE == 5, 1);
    TLS_VALUE = 9;
    ready = CreateEventA(0, TRUE, FALSE, 0);
    go = CreateEventA(0, TRUE, FALSE, 0);
    CHECK(ready && go, 2);
    HANDLE old = CreateThread(0, 0, worker, (void *)1, 0, 0);
    CHECK(old && WaitForSingleObject(ready, 5000) == WAIT_OBJECT_0, 3);
    CHECK(!LoadLibraryA("libtlsinvalid.dll") && GetLastError() == ERROR_BAD_EXE_FORMAT, 14);
    CHECK(!GetModuleHandleA("libtlsinvalid.dll") && TLS_VALUE == 9, 15);
    for (unsigned i = 0; i < 2; ++i) {
        CHECK(!LoadLibraryA("libtlsrefuse.dll"), 4);
        CHECK(GetLastError() == ERROR_DLL_INIT_FAILED && !GetModuleHandleA("libtlsrefuse.dll"), 5);
        CHECK(TLS_VALUE == 9, 6);
    }
    HMODULE h = LoadLibraryA("libdyntls.dll");
    CHECK(h, 7);
    get_value = (int (*)(void))(ULONG_PTR)GetProcAddress(h, "tls_get");
    set_value = (void (*)(int))(ULONG_PTR)GetProcAddress(h, "tls_set");
    unsigned (*status)(void) = (unsigned (*)(void))(ULONG_PTR)GetProcAddress(h, "tls_status");
    CHECK(get_value && set_value && status && get_value() == 11, 8);
    CHECK(LoadLibraryA("libdyntls.dll") == h && get_value() == 11, 9);
    CHECK(SetEvent(go) && WaitForSingleObject(old, 5000) == WAIT_OBJECT_0, 10);
    CHECK(!worker_failure && get_value() == 11 && TLS_VALUE == 9, 11);
    HANDLE fresh = CreateThread(0, 0, worker, 0, 0, 0);
    CHECK(fresh && WaitForSingleObject(fresh, 5000) == WAIT_OBJECT_0, 12);
    CHECK(!worker_failure && status() && get_value() == 11 && TLS_VALUE == 9, 13);
    CloseHandle(old); CloseHandle(fresh); CloseHandle(ready); CloseHandle(go);
    return 42;
}
