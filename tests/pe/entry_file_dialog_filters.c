/* Filter order, initial type, returned type and suffix independence, A and W. */
#include <windows.h>
#include <commdlg.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
int entry(void) {
    char file[128] = {0};
    OPENFILENAMEA a = {0};
    a.lStructSize = sizeof(a);
    a.lpstrFile = file; a.nMaxFile = 128;
    a.lpstrFilter = "Rich text\0*.rtf;*.doc\0All files\0*.*\0";
    a.nFilterIndex = 2;
    a.lpstrDefExt = "rtf";
    CHECK(GetSaveFileNameA(&a));
    CHECK(a.nFilterIndex == 1);
    CHECK(lstrcmpA(file, "C:\\docs\\new.rtf") == 0);
    WCHAR wide[128] = {0};
    OPENFILENAMEW w = {0};
    w.lStructSize = sizeof(w);
    w.lpstrFile = wide; w.nMaxFile = 128;
    w.lpstrFilter = L"Rich text\0*.rtf;*.doc\0All files\0*.*\0";
    w.nFilterIndex = 0;
    w.lpstrDefExt = L"rtf";
    CHECK(GetSaveFileNameW(&w));
    CHECK(w.nFilterIndex == 2);
    CHECK(lstrcmpW(wide, L"C:\\docs\\new.rtf") == 0);
    w.nFilterIndex = 99;
    CHECK(GetOpenFileNameW(&w));
    CHECK(w.nFilterIndex == 2);
    return 42;
}
