#include <windows.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
int entry(void) {
    HMODULE module = GetModuleHandleW(NULL);
    CHECK(module != NULL && module == GetModuleHandleA(NULL));
    CHECK(GetModuleHandleA("missing.dll") == NULL && GetLastError() == ERROR_MOD_NOT_FOUND);
    HRSRC r = FindResourceA(NULL, MAKEINTRESOURCEA(101), RT_RCDATA);
    CHECK(r != NULL && r == FindResourceW(module, L"#101", MAKEINTRESOURCEW(10)));
    CHECK(SizeofResource(NULL, r) == 4);
    HGLOBAL loaded = LoadResource(module, r);
    CHECK(loaded != NULL);
    WORD *data = LockResource(loaded);
    CHECK(data[0] == 0x1234 && data[1] == 0x5678);
    CHECK(FreeResource(loaded) == FALSE && data[0] == 0x1234);
    r = FindResourceExW(module, MAKEINTRESOURCEW(10), MAKEINTRESOURCEW(101), 0x40c);
    CHECK(r && SizeofResource(module, r) == 2);
    CHECK(*(WORD *)LockResource(LoadResource(NULL, r)) == 0x4321);
    CHECK(FindResourceExA(module, RT_RCDATA, MAKEINTRESOURCEA(101), 0x411) == NULL);
    CHECK(GetLastError() == ERROR_RESOURCE_LANG_NOT_FOUND);
    r = FindResourceA(module, "named", RT_RCDATA);
    CHECK(r && *(WORD *)LockResource(LoadResource(module, r)) == 0xabcd);
    CHECK(!FindResourceA(module, MAKEINTRESOURCEA(999), RT_RCDATA));
    CHECK(GetLastError() == ERROR_RESOURCE_NAME_NOT_FOUND);
    CHECK(!FindResourceA(module, MAKEINTRESOURCEA(101), MAKEINTRESOURCEA(999)));
    CHECK(GetLastError() == ERROR_RESOURCE_TYPE_NOT_FOUND);
    CHECK(!LoadResource(module, (HRSRC)1));
    CHECK(!SizeofResource((HMODULE)1, r));
    WCHAR wide[10] = {0};
    char narrow[10] = {0};
    CHECK(LoadStringW(module, 16, wide, 10) == 5 && wide[0] == 'H' && wide[4] == 'o' && wide[5] == 0);
    wide[3] = 0x1234;
    CHECK(LoadStringW(NULL, 16, wide, 3) == 2 && wide[1] == 'e' && wide[2] == 0 && wide[3] == 0x1234);
    CHECK(LoadStringA(module, 16, narrow, 4) == 3 && narrow[2] == 'l' && narrow[3] == 0);
    CHECK(LoadStringW(module, 18, wide, 10) == 4 && wide[3] == 0xe9);
    CHECK(LoadStringA(module, 18, narrow, 10) == 4 && (BYTE)narrow[3] == 0xe9);
    const WCHAR *pointer = NULL;
    CHECK(LoadStringW(module, 16, (WCHAR *)&pointer, 0) == 5 && pointer[4] == 'o');
    CHECK(LoadStringW(module, 31, wide, 10) == 4 && wide[0] == 'L');
    CHECK(LoadStringW(module, 32, wide, 10) == 4 && wide[0] == 'N');
    CHECK(LoadStringW(module, 33, wide, 10) == 3 && wide[0] == 'A' && wide[1] == 0 && wide[2] == 'B');
    CHECK(LoadStringW(module, 17, wide, 10) == 0 && wide[0] == 0);
    CHECK(LoadStringW(module, 16, wide, 1) == 0 && wide[0] == 0);
    CHECK(LoadStringW(module, 999, wide, 10) == 0);
    CHECK(LoadStringW(module, 16, (WCHAR *)1, 10) == 0 && GetLastError() == ERROR_NOACCESS);
    CHECK(LoadStringA(module, 16, narrow, 0) == 0 && GetLastError() == ERROR_INVALID_PARAMETER);
    return 0;
}
