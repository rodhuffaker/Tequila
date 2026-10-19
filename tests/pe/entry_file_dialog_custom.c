/* OPENFILENAME custom filters use nFilterIndex zero and retain the last
 * selected pattern in lpstrCustomFilter's second string. */
#include <windows.h>
#include <commdlg.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)

int entry(void) {
    WCHAR file[128] = {0};
    WCHAR custom[128] = L"Custom files\0*.cst";
    OPENFILENAMEW ofn = {0};
    ofn.lStructSize = sizeof(ofn);
    ofn.lpstrFile = file;
    ofn.nMaxFile = 128;
    ofn.lpstrFilter = L"Text files\0*.txt\0All files\0*.*\0";
    ofn.lpstrCustomFilter = custom;
    ofn.nMaxCustFilter = 128;
    ofn.nFilterIndex = 0;

    CHECK(GetOpenFileNameW(&ofn));
    CHECK(ofn.nFilterIndex == 2);
    CHECK(lstrcmpW(file, L"C:\\docs\\custom.txt") == 0);
    CHECK(lstrcmpW(custom + 13, L"*.*") == 0);

    file[0] = 0;
    ofn.nFilterIndex = 0;
    CHECK(GetOpenFileNameW(&ofn));
    CHECK(ofn.nFilterIndex == 0);
    CHECK(lstrcmpW(custom + 13, L"*.*") == 0);

    char file_a[128] = {0};
    char custom_a[128] = "Custom files\0*.cst";
    OPENFILENAMEA ofn_a = {0};
    ofn_a.lStructSize = sizeof(ofn_a);
    ofn_a.lpstrFile = file_a;
    ofn_a.nMaxFile = 128;
    ofn_a.lpstrFilter = "Text files\0*.txt\0All files\0*.*\0";
    ofn_a.lpstrCustomFilter = custom_a;
    ofn_a.nMaxCustFilter = 128;
    ofn_a.nFilterIndex = 0;
    CHECK(GetOpenFileNameA(&ofn_a));
    CHECK(ofn_a.nFilterIndex == 2);
    CHECK(lstrcmpA(file_a, "C:\\docs\\custom.txt") == 0);
    CHECK(lstrcmpA(custom_a + 13, "*.*") == 0);

    file_a[0] = 0;
    ofn_a.nFilterIndex = 0;
    CHECK(GetOpenFileNameA(&ofn_a));
    CHECK(ofn_a.nFilterIndex == 0);
    CHECK(lstrcmpA(custom_a + 13, "*.*") == 0);
    return 42;
}
