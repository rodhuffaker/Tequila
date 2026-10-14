/* A no-suffix Save As may resolve to an existing file after lpstrDefExt. */
#include <windows.h>
#include <commdlg.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)

int entry(void) {
    WCHAR file[64] = L"untouched";
    OPENFILENAMEW dialog = {0};
    dialog.lStructSize = sizeof(dialog);
    dialog.lpstrFile = file;
    dialog.nMaxFile = 64;
    dialog.lpstrDefExt = L"rtf";
    dialog.Flags = OFN_OVERWRITEPROMPT;
    CHECK(!GetSaveFileNameW(&dialog));
    CHECK(CommDlgExtendedError() == 0);
    CHECK(lstrcmpW(file, L"untouched") == 0);
    CHECK(GetSaveFileNameW(&dialog));
    CHECK(lstrcmpW(file, L"C:\\docs\\new.rtf") == 0);
    CHECK(dialog.nFileOffset == 8 && dialog.nFileExtension == 12);
    return 42;
}
