#include <windows.h>
#define CHECK(c) do { if (!(c)) return __LINE__; } while (0)
__declspec(dllimport) unsigned base_add(unsigned, unsigned);
unsigned entry(void) {
    CHECK(base_add(2, 3) == 5);
    HMODULE modules[] = { GetModuleHandleA("libbase.dll"), LoadLibraryA("libplug.dll") };
    const char *names[] = { "C:\\libbase.dll", "C:\\LiBpLuG.dll" };
    for (unsigned i = 0; i < 2; ++i) {
        char name[256];
        WCHAR wide[256];
        CHECK(modules[i] != 0);
        CHECK(GetModuleFileNameA(modules[i], name, 256) == (DWORD)lstrlenA(names[i]));
        CHECK(lstrcmpA(name, names[i]) == 0);
        CHECK(GetModuleFileNameW(modules[i], wide, 256) == (DWORD)lstrlenA(names[i]));
        for (unsigned j = 0; names[i][j]; ++j) CHECK(wide[j] == (BYTE)names[i][j]);
        HANDLE f = CreateFileW(wide, GENERIC_READ, FILE_SHARE_READ, 0, OPEN_EXISTING, 0, 0);
        CHECK(f != INVALID_HANDLE_VALUE);
        CHECK(CloseHandle(f));
    }
    return 0;
}
