/* Save As adds lpstrDefExt only when the selected name has no suffix. */
#include <windows.h>
#include <commdlg.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)

int entry(void) {
    OPENFILENAMEW wide = {0};
    WCHAR file[64] = {0};
    wide.lStructSize = sizeof(wide);
    wide.lpstrFile = file;
    wide.nMaxFile = 64;
    wide.lpstrDefExt = L"rtf";
    wide.Flags = OFN_OVERWRITEPROMPT;
    CHECK(GetSaveFileNameW(&wide));
    CHECK(lstrcmpW(file, L"C:\\docs\\new.rtf") == 0);
    CHECK(wide.nFileOffset == 8 && wide.nFileExtension == 12);
    CHECK(!(wide.Flags & OFN_EXTENSIONDIFFERENT));
    CHECK(CommDlgExtendedError() == 0);

    OPENFILENAMEA ansi = {0};
    char narrow[64] = {0};
    ansi.lStructSize = sizeof(ansi);
    ansi.lpstrFile = narrow;
    ansi.nMaxFile = 64;
    ansi.lpstrDefExt = "rtf";
    CHECK(GetSaveFileNameA(&ansi));
    CHECK(lstrcmpA(narrow, "C:\\docs\\new.rtf") == 0);
    CHECK(ansi.nFileOffset == 8 && ansi.nFileExtension == 12);
    return 42;
}
