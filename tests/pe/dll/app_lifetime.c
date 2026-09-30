#include <windows.h>
#include <winternl.h>
__declspec(dllimport) unsigned pure_add(unsigned, unsigned);
static unsigned observations[16], observed, bad;
static HANDLE ready[2], go;
static DWORD WINAPI ref_worker(void *arg) {
    unsigned i = (unsigned)(ULONG_PTR)arg;
    HMODULE h = LoadLibraryA("libplug.dll");
    if (!h) return 1;
    SetEvent(ready[i]);
    if (WaitForSingleObject(go, 5000) != WAIT_OBJECT_0) return 2;
    return FreeLibrary(h) ? 0 : 3;
}
static unsigned module_count(void) {
    PEB *peb;
    __asm__ volatile("movq %%gs:0x60, %0" : "=r"(peb));
    LIST_ENTRY *head = &peb->Ldr->InMemoryOrderModuleList;
    LIST_ENTRY *node = head->Flink;
    unsigned count = 0;
    while (node != head && count < 64) {
        if (node->Flink->Blink != node || node->Blink->Flink != node) return 100;
        ++count; node = node->Flink;
    }
    return count;
}
static void observer(unsigned id, unsigned stage, void *base, int valid) {
    if (!valid || !GetProcAddress(base, "life_value") || module_count() >= 100) bad = 1;
    if (observed < 16) observations[observed++] = id * 10 + stage;
    else bad = 2;
}
#define CHECK(c, code) do { if (!(c)) return code; } while (0)
static int set_observer(HMODULE h) {
    void (*set)(void (*)(unsigned, unsigned, void *, int)) =
        (void (*)(void (*)(unsigned, unsigned, void *, int)))(ULONG_PTR)GetProcAddress(h, "life_observe");
    if (!set) return 0;
    set(observer);
    return 1;
}
unsigned entry(void) {
    unsigned initial = module_count();
    HMODULE a = LoadLibraryA("liblife_a.dll");
    HMODULE dep = GetModuleHandleA("liblife_dep.dll");
    CHECK(a && dep && set_observer(a) && set_observer(dep) && lstrlenA((LPCSTR)a) > 0, 1);
    CHECK(LoadLibraryW(L"LIBLIFE_A.DLL") == a, 2);
    CHECK(FreeLibrary(a) && GetModuleHandleA("liblife_a.dll") == a && !observed, 3);
    HMODULE b = LoadLibraryExA("liblife_b.dll", 0, 0);
    CHECK(b && set_observer(b), 4);
    CHECK(LoadLibraryA("liblife_dep.dll") == dep, 5);
    SetLastError(1234);
    CHECK(FreeLibrary(GetModuleHandleA("liblife_a.dll")) && GetLastError() == 1234, 6);
    CHECK(!GetModuleHandleA("liblife_a.dll") && GetModuleHandleA("liblife_dep.dll") == dep, 7);
    CHECK(observed == 2 && observations[0] == 10 && observations[1] == 11 && !bad, 8);
    CHECK(lstrlenA((LPCSTR)a) == 0, 9);
    CHECK(!FreeLibrary(a) && GetLastError() == ERROR_INVALID_HANDLE, 10);
    CHECK(FreeLibrary(b) && !GetModuleHandleA("liblife_b.dll") && GetModuleHandleA("liblife_dep.dll") == dep, 11);
    CHECK(observed == 4 && observations[2] == 20 && observations[3] == 21 && !bad, 12);
    CHECK(FreeLibrary(dep) && !GetModuleHandleA("liblife_dep.dll"), 13);
    CHECK(observed == 6 && observations[4] == 30 && observations[5] == 31 && !bad, 14);
    CHECK(module_count() == initial, 15);
    // Reload must initialize fresh memory and TLS, not reuse previous records.
    a = LoadLibraryA("liblife_a.dll");
    CHECK(a && module_count() == initial + 2, 16);
    int (*value)(void) = (int (*)(void))(ULONG_PTR)GetProcAddress(a, "life_value");
    CHECK(value && value() == 11, 17);
    CHECK(FreeLibrary(a) && module_count() == initial, 18);
    // A cycle has no references from outside after its one root is released.
    HMODULE cycle = LoadLibraryA("libcyca.dll");
    CHECK(cycle && GetModuleHandleA("libcycb.dll"), 19);
    CHECK(FreeLibrary(cycle) && !GetModuleHandleA("libcyca.dll") && !GetModuleHandleA("libcycb.dll"), 20);
    // Forwarder strings also keep their target modules alive.
    HMODULE forward = LoadLibraryA("liblookup.dll");
    HMODULE target = GetModuleHandleA("libbase.dll");
    CHECK(forward && target && GetProcAddress(forward, "by_chain"), 28);
    CHECK(FreeLibrary(target) && GetModuleHandleA("libbase.dll") == target, 29);
    CHECK(FreeLibrary(forward) && !GetModuleHandleA("liblookup.dll")
        && !GetModuleHandleA("libfwd.dll") && !GetModuleHandleA("libbase.dll"), 30);
    // Startup DLLs and system behavior handles remain pinned.
    CHECK(FreeLibrary(GetModuleHandleA("libpure.dll")) && pure_add(20, 22) == 42, 21);
    CHECK(FreeLibrary(GetModuleHandleA("kernel32.dll")), 22);
    CHECK(!FreeLibrary((HMODULE)(ULONG_PTR)0x1234) && GetLastError() == ERROR_INVALID_HANDLE, 23);
    // Two simultaneous callers acquire distinct references to one mapping.
    HMODULE plug = LoadLibraryA("libplug.dll");
    go = CreateEventA(0, TRUE, FALSE, 0);
    HANDLE threads[2];
    for (unsigned i = 0; i < 2; ++i) {
        ready[i] = CreateEventA(0, TRUE, FALSE, 0);
        threads[i] = CreateThread(0, 0, ref_worker, (void *)(ULONG_PTR)i, 0, 0);
        CHECK(threads[i] && WaitForSingleObject(ready[i], 5000) == WAIT_OBJECT_0, 24);
    }
    CHECK(FreeLibrary(plug) && GetModuleHandleA("libplug.dll") == plug, 25);
    SetEvent(go);
    for (unsigned i = 0; i < 2; ++i) {
        DWORD code;
        CHECK(WaitForSingleObject(threads[i], 5000) == WAIT_OBJECT_0 && GetExitCodeThread(threads[i], &code) && !code, 26);
        CloseHandle(threads[i]); CloseHandle(ready[i]);
    }
    CloseHandle(go);
    CHECK(!GetModuleHandleA("libplug.dll") && module_count() == initial, 27);
    return 42;
}
