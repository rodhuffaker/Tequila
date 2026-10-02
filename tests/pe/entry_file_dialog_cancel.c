#include <windows.h>
#include <commdlg.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)

int entry(void) {
    OPENFILENAMEW ofn = {0};
    ofn.lStructSize = sizeof(ofn);
    CHECK(!GetOpenFileNameW(&ofn));
    CHECK(CommDlgExtendedError() == 0);
    CHECK(!GetSaveFileNameW(&ofn));
    CHECK(CommDlgExtendedError() == 0);
    CHECK(!GetOpenFileNameW(NULL));
    CHECK(CommDlgExtendedError() == 2);
    return 42;
}
