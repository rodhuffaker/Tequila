/* An explicitly chosen suffix must be preserved, with the difference flag. */
#include <windows.h>
#include <commdlg.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
int entry(void) {
    WCHAR file[64] = {0};
    OPENFILENAMEW dialog = {0};
    dialog.lStructSize = sizeof(dialog);
    dialog.lpstrFile = file;
    dialog.nMaxFile = 64;
    dialog.lpstrDefExt = L"rtf";
    dialog.Flags = OFN_OVERWRITEPROMPT;
    CHECK(GetSaveFileNameW(&dialog));
    CHECK(lstrcmpW(file, L"C:\\docs\\new.txt") == 0);
    CHECK(dialog.nFileOffset == 8 && dialog.nFileExtension == 12);
    CHECK(dialog.Flags & OFN_EXTENSIONDIFFERENT);
    return 42;
}
