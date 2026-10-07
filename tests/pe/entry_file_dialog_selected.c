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
    CHECK(GetSaveFileNameW(&ofn));
    CHECK(CommDlgExtendedError() == 0);
    OPENFILENAMEA ansi = {0};
    char narrow[64] = {0};
    ansi.lStructSize = sizeof(ansi);
    ansi.lpstrFile = narrow;
    ansi.nMaxFile = sizeof(narrow);
    CHECK(GetOpenFileNameA(&ansi));
    CHECK(lstrcmpA(narrow, "C:\\docs\\sample.rtf") == 0);
    CHECK(ansi.nFileOffset == 8 && ansi.nFileExtension == 15);
    CHECK(GetSaveFileNameA(&ansi));
    ansi.nMaxFile = 2;
    narrow[0] = 'x';
    CHECK(!GetOpenFileNameA(&ansi));
    CHECK(CommDlgExtendedError() == FNERR_BUFFERTOOSMALL);
    CHECK(*(WORD *)narrow == 19);
    return 42;
}
