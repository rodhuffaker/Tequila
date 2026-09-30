#include <windows.h>
#define CHECK(c, code) do { if (!(c)) ExitProcess(code); } while (0)
unsigned entry(void) {
    HMODULE h = LoadLibraryA("liblookup.dll");
    CHECK(h, 1);
    HMODULE base = GetModuleHandleA("libbase.dll");
    HMODULE system = GetModuleHandleA("kernel32.dll");
    FARPROC add = GetProcAddress(base, "base_add");
    CHECK(add, 2);
    const char *names[] = {"by_name", "by_ordinal", "by_chain"};
    for (unsigned i = 0; i < 3; ++i) {
        SetLastError(0x1234);
        FARPROC p = GetProcAddress(h, names[i]);
        CHECK(p == add && GetLastError() == 0x1234, 3);
        CHECK(GetProcAddress(h, (LPCSTR)(ULONG_PTR)(i + 1)) == add, 4);
        unsigned (*call)(unsigned, unsigned) = (unsigned (*)(unsigned, unsigned))(ULONG_PTR)p;
        CHECK(call(20, 22) == 42, 5);
    }
    FARPROC tick = GetProcAddress(h, "system_name");
    CHECK(tick && tick == GetProcAddress(system, "GetTickCount"), 6);
    DWORD (WINAPI *get_tick)(void) = (DWORD (WINAPI *)(void))(ULONG_PTR)tick;
    (void)get_tick();
    const char *bad[] = {"missing_module", "missing_export", "self_cycle", "cycle_a",
        "system_ordinal", "missing_system_export", "missing_ordinal", "not_exported"};
    for (unsigned i = 0; i < sizeof(bad) / sizeof(bad[0]); ++i) {
        SetLastError(0);
        CHECK(!GetProcAddress(h, bad[i]), 7);
        CHECK(GetLastError() == ERROR_PROC_NOT_FOUND, 8);
    }
    CHECK(!GetProcAddress(h, (LPCSTR)(ULONG_PTR)65000), 9);
    CHECK(!GetProcAddress((HMODULE)(ULONG_PTR)0x1234, "base_add"), 10);
    CHECK(!GetProcAddress(system, (LPCSTR)(ULONG_PTR)1), 11);
    CHECK(GetProcAddress(h, "by_name") == add, 12);
    ExitProcess(42);
    return 0;
}
