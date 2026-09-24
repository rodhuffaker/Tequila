#include <windows.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
int entry(void) {
    HMENU menu = CreateMenu(), popup = CreatePopupMenu();
    CHECK(menu && popup && IsMenu(menu) && GetMenuItemCount(menu) == 0);
    CHECK(AppendMenuA(popup, MF_STRING, 10, "Open"));
    CHECK(AppendMenuW(popup, MF_STRING, 20, L"Close"));
    CHECK(AppendMenuA(menu, MF_POPUP, (UINT_PTR)popup, "File"));
    CHECK(GetSubMenu(menu, 0) == popup && GetMenuItemID(menu, 0) == (UINT)-1);
    CHECK(GetMenuItemCount(popup) == 2 && GetMenuItemID(popup, 0) == 10);
    CHECK(InsertMenuA(menu, 20, MF_BYCOMMAND, 15, "Middle"));
    CHECK(GetMenuItemID(popup, 1) == 15);
    CHECK(InsertMenuW(popup, 0, MF_BYPOSITION, 5, L"First"));
    CHECK(GetMenuItemID(popup, 0) == 5);
    char text[12]; WCHAR wide[12];
    CHECK(GetMenuStringA(menu, 15, text, 12, MF_BYCOMMAND) == 6 && text[0] == 'M');
    CHECK(GetMenuStringW(popup, 0, wide, 3, MF_BYPOSITION) == 2 && wide[0] == 'F' && wide[2] == 0);
    CHECK(GetMenuStringW(menu, 15, NULL, 0, MF_BYCOMMAND) == 6);
    CHECK(CheckMenuItem(menu, 10, MF_CHECKED) == MF_UNCHECKED);
    CHECK(CheckMenuItem(menu, 10, MF_UNCHECKED) == MF_CHECKED);
    CHECK(EnableMenuItem(menu, 20, MF_GRAYED) == MF_ENABLED);
    CHECK((GetMenuState(menu, 20, MF_BYCOMMAND) & MF_GRAYED) != 0);
    CHECK(RemoveMenu(menu, 0, MF_BYPOSITION) && IsMenu(popup));
    CHECK(GetMenuItemCount(menu) == 0);
    CHECK(AppendMenuA(menu, MF_POPUP, (UINT_PTR)popup, "File"));
    CHECK(DeleteMenu(menu, 0, MF_BYPOSITION) && !IsMenu(popup));
    CHECK(DestroyMenu(menu) && !IsMenu(menu));
    CHECK(!DestroyMenu(menu) && GetLastError() == ERROR_INVALID_MENU_HANDLE);
    CHECK(GetMenuItemCount(menu) == -1);
    menu = LoadMenuW(NULL, MAKEINTRESOURCEW(201));
    CHECK(menu && GetMenuItemCount(menu) == 1);
    popup = GetSubMenu(menu, 0);
    CHECK(popup && GetMenuItemCount(popup) == 4);
    CHECK(GetMenuItemID(popup, 0) == 101);
    CHECK(GetMenuState(popup, 1, MF_BYPOSITION) & MF_SEPARATOR);
    CHECK(GetMenuState(menu, 103, MF_BYCOMMAND) & MF_CHECKED);
    CHECK(GetMenuState(menu, 102, MF_BYCOMMAND) & MF_GRAYED);
    HMENU nested = GetSubMenu(popup, 2);
    CHECK(nested && GetMenuItemID(nested, 0) == 103);
    HMENU second = LoadMenuA(NULL, MAKEINTRESOURCEA(201));
    CHECK(second && second != menu);
    CHECK(DestroyMenu(menu) && !IsMenu(popup) && !IsMenu(nested) && IsMenu(second));
    CHECK(DestroyMenu(second));
    CHECK(!LoadMenuA(NULL, MAKEINTRESOURCEA(999)));
    return 0;
}
