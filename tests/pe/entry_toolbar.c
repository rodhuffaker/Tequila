#include <windows.h>
#include <commctrl.h>
#include <stddef.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
_Static_assert(sizeof(TBBUTTON) == 32, "Win64 size");
_Static_assert(offsetof(TBBUTTON, dwData) == 16 && offsetof(TBBUTTON, iString) == 24, "Win64 offsets");
static unsigned commands;
static HWND destroy_on_command;
static LRESULT CALLBACK parent_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_COMMAND && LOWORD(w) == 301) {
        ++commands;
        if (destroy_on_command) { HWND bar = destroy_on_command; destroy_on_command = NULL; DestroyWindow(bar); }
    }
    return DefWindowProcW(h, m, w, l);
}
int entry(void) {
    WNDCLASSW wc = {0}; wc.lpfnWndProc = parent_proc; wc.lpszClassName = L"ToolbarParent"; wc.hInstance = GetModuleHandleW(NULL);
    CHECK(RegisterClassW(&wc));
    HWND parent = CreateWindowExW(0, wc.lpszClassName, L"Toolbar", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 0, 0, 600, 320, NULL, NULL, wc.hInstance, NULL);
    CHECK(parent);
    TBBUTTON buttons[2] = {{0}};
    buttons[0].iBitmap = I_IMAGENONE; buttons[0].idCommand = 301; buttons[0].fsState = TBSTATE_ENABLED;
    buttons[0].dwData = (DWORD_PTR)0x123456789abcdef0ULL; buttons[0].iString = (INT_PTR)"One";
    buttons[1].iBitmap = 8; buttons[1].fsStyle = BTNS_SEP;
    HWND bar = CreateToolbarEx(parent, WS_VISIBLE | CCS_TOP, 201, 0, NULL, 0, buttons, 2, 40, 24, 0, 0, sizeof(TBBUTTON));
    CHECK(bar && GetParent(bar) == parent && GetDlgItem(parent, 201) == bar);
    CHECK(SendMessageW(bar, TB_BUTTONCOUNT, 0, 0) == 2);
    TBBUTTON out = {0};
    CHECK(SendMessageW(bar, TB_GETBUTTON, 0, (LPARAM)&out));
    CHECK(out.dwData == buttons[0].dwData && out.iString == buttons[0].iString && out.idCommand == 301);
    CHECK(SendMessageW(bar, TB_COMMANDTOINDEX, 301, 0) == 0 && SendMessageW(bar, TB_COMMANDTOINDEX, 999, 0) == -1);
    CHECK(!SendMessageW(bar, TB_GETBUTTON, 2, (LPARAM)&out) && !SendMessageW(bar, TB_GETBUTTON, 0, 1));
    RECT r;
    CHECK(SendMessageW(bar, TB_GETITEMRECT, 0, (LPARAM)&r) && r.right == 40 && r.bottom == 24);
    CHECK(SendMessageW(bar, TB_GETRECT, 301, (LPARAM)&r) && r.right == 40);
    CHECK(SendMessageW(bar, TB_GETBUTTONSIZE, 0, 0) == MAKELONG(40,24));
    CHECK(SendMessageW(bar, TB_ENABLEBUTTON, 301, FALSE));
    SendMessageW(bar, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(3,3)); SendMessageW(bar, WM_LBUTTONUP, 0, MAKELPARAM(3,3));
    CHECK(commands == 0);
    CHECK(SendMessageW(bar, TB_ENABLEBUTTON, 301, TRUE));
    SendMessageW(bar, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(3,3)); SendMessageW(bar, WM_LBUTTONUP, 0, MAKELPARAM(3,3));
    CHECK(commands == 1);
    CHECK(SendMessageW(bar, TB_HIDEBUTTON, 301, TRUE));
    CHECK(SendMessageW(bar, TB_GETSTATE, 301, 0) == (TBSTATE_ENABLED | TBSTATE_HIDDEN));
    CHECK(SendMessageW(bar, TB_GETITEMRECT, 1, (LPARAM)&r) && r.left == 0);
    CHECK(SendMessageW(bar, TB_HIDEBUTTON, 301, FALSE));
    CHECK(!SendMessageW(bar, TB_ADDBUTTONSW, 1, 1));
    buttons[0].iBitmap = 0;
    CHECK(!SendMessageW(bar, TB_ADDBUTTONSA, 1, (LPARAM)buttons));
    CHECK(SendMessageW(bar, TB_BUTTONCOUNT, 0, 0) == 2);
    CHECK(!CreateToolbarEx(parent, 0, 202, 1, wc.hInstance, 1, NULL, 0, 0,0,0,0,32));
    CHECK(!CreateToolbarEx(parent, 0, 202, 0, NULL, 0, NULL, 0, 0,0,0,0,16) && GetLastError() == ERROR_INVALID_PARAMETER);
    HWND direct = CreateWindowExW(0, TOOLBARCLASSNAMEW, NULL, WS_CHILD | CCS_NORESIZE, 10, 10, 80, 30, parent, (HMENU)202, wc.hInstance, NULL);
    CHECK(direct);
    buttons[0].iBitmap = I_IMAGENONE; buttons[0].iString = (INT_PTR)L"Wide";
    CHECK(!SendMessageW(direct, TB_ADDBUTTONSW, 1, (LPARAM)buttons));
    SendMessageW(direct, TB_BUTTONSTRUCTSIZE, sizeof(TBBUTTON), 0);
    CHECK(SendMessageW(direct, TB_ADDBUTTONSW, 1, (LPARAM)buttons));
    CHECK(SendMessageW(direct, TB_INSERTBUTTONW, 0, (LPARAM)&buttons[1]));
    CHECK(SendMessageW(direct, TB_COMMANDTOINDEX, 301, 0) == 1);
    CHECK(SendMessageW(direct, TB_DELETEBUTTON, 0, 0));
    CHECK(!SendMessageW(direct, TB_DELETEBUTTON, 4, 0));
    CHECK(SendMessageW(bar, TB_SETBUTTONSIZE, 0, MAKELONG(60,28)));
    CHECK(SendMessageW(bar, TB_GETBUTTONSIZE, 0, 0) == MAKELONG(60,28));
    CHECK(!SendMessageW(bar, TB_SETBUTTONSIZE, 0, 0));
    UpdateWindow(parent); UpdateWindow(bar);
    HDC dc = GetDC(bar); CHECK(dc);
    CHECK(GetPixel(dc, 4, 27) == GetSysColor(COLOR_BTNSHADOW));
    CHECK(ReleaseDC(bar, dc));
    destroy_on_command = bar;
    SendMessageW(bar, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(3,3)); SendMessageW(bar, WM_LBUTTONUP, 0, MAKELPARAM(3,3));
    CHECK(commands == 2 && !IsWindow(bar));
    CHECK(DestroyWindow(parent) && !IsWindow(direct));
    return 42;
}
