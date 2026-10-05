#include <windows.h>
#include <commdlg.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)

int entry(void) {
    OPENFILENAMEW ofn = {0};
    WCHAR file[64] = {0};
    ofn.lStructSize = sizeof(ofn);
    ofn.lpstrFile = file;
    ofn.nMaxFile = 64;
    const WCHAR expected[] = L"C:\\docs\\sample.rtf";
    unsigned i;
    CHECK(GetOpenFileNameW(&ofn));
    CHECK(CommDlgExtendedError() == 0);
    for (i = 0; i < sizeof(expected) / sizeof(expected[0]); ++i)
        CHECK(file[i] == expected[i]);
    CHECK(ofn.nFileOffset == 8);
    CHECK(ofn.nFileExtension == 15);
    return 42;
}
