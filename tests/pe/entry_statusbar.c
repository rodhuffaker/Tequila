#include <windows.h>
#include <commctrl.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
static unsigned changes;
static LRESULT CALLBACK parent_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_NOTIFY) {
        NMHDR *hdr = (NMHDR *)l;
        if (hdr->code == SBN_SIMPLEMODECHANGE && hdr->idFrom == 101 && w == 101) ++changes;
    }
    return DefWindowProcW(h, m, w, l);
}
int entry(void) {
    WNDCLASSW wc = {0}; wc.lpfnWndProc = parent_proc; wc.lpszClassName = L"StatusParent";
    wc.hInstance = GetModuleHandleW(NULL);
    CHECK(RegisterClassW(&wc));
    HWND parent = CreateWindowExW(0, wc.lpszClassName, L"Status", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 0, 0, 400, 240, NULL, NULL, wc.hInstance, NULL);
    CHECK(parent);
    HWND status = CreateStatusWindowW(WS_CHILD | WS_VISIBLE, L"Ready", parent, 101);
    CHECK(status && IsWindowUnicode(status) && GetParent(status) == parent && GetDlgItem(parent, 101) == status);
    WCHAR text[32]; char ansi[32];
    CHECK(SendMessageW(status, SB_GETTEXTLENGTHW, 0, 0) == 5);
    CHECK(SendMessageW(status, SB_GETTEXTW, 0, (LPARAM)text) == 5 && text[0] == 'R' && text[5] == 0);
    RECT client, bar, part;
    CHECK(GetClientRect(parent, &client) && GetWindowRect(status, &bar));
    POINT points[2] = {{bar.left, bar.top}, {bar.right, bar.bottom}};
    MapWindowPoints(NULL, parent, points, 2);
    CHECK(points[0].x == 0 && points[1].x == client.right && points[1].y == client.bottom && points[0].y < points[1].y);
    int borders[3];
    CHECK(SendMessageW(status, SB_GETBORDERS, 0, (LPARAM)borders));
    CHECK(borders[0] >= 0 && borders[1] > 0 && borders[2] >= 0);
    int edges[3] = {100, 220, -1}, out[4] = {0, 0, 0, 999};
    CHECK(SendMessageW(status, SB_SETPARTS, 3, (LPARAM)edges));
    CHECK(SendMessageW(status, SB_GETPARTS, 0, 0) == 3);
    CHECK(SendMessageW(status, SB_GETPARTS, 4, (LPARAM)out) == 3 && out[0] == 100 && out[1] == 220 && out[2] == -1 && out[3] == 999);
    CHECK(SendMessageW(status, SB_SETTEXTW, 1 | SBT_POPOUT, (LPARAM)L"\x03a9"));
    CHECK(SendMessageA(status, SB_SETTEXTA, 2 | SBT_NOBORDERS, (LPARAM)"caf\xe9"));
    CHECK(SendMessageW(status, SB_GETTEXTLENGTHW, 1, 0) == MAKELONG(1, SBT_POPOUT));
    CHECK(SendMessageW(status, SB_GETTEXTW, 1, (LPARAM)text) == MAKELONG(1, SBT_POPOUT) && text[0] == 0x03a9 && text[1] == 0);
    CHECK(SendMessageW(status, SB_GETTEXTW, 2, (LPARAM)text) == MAKELONG(4, SBT_NOBORDERS) && text[3] == 0xe9 && text[4] == 0);
    CHECK(SendMessageA(status, SB_GETTEXTA, 2, (LPARAM)ansi) == MAKELONG(4, SBT_NOBORDERS) && (unsigned char)ansi[3] == 0xe9 && ansi[4] == 0);
    CHECK(SendMessageW(status, SB_GETRECT, 1, (LPARAM)&part) && part.left == edges[0] + borders[2] && part.right == edges[1]);
    CHECK(SendMessageW(status, SB_GETRECT, 2, (LPARAM)&part) && part.right == client.right);
    CHECK(!SendMessageW(status, SB_SETPARTS, 0, (LPARAM)edges));
    CHECK(!SendMessageW(status, SB_SETPARTS, 257, (LPARAM)edges));
    CHECK(!SendMessageW(status, SB_SETPARTS, 3, 1));
    int invalid[2] = {200, 100};
    CHECK(!SendMessageW(status, SB_SETPARTS, 2, (LPARAM)invalid));
    CHECK(SendMessageW(status, SB_GETPARTS, 0, 0) == 3);
    CHECK(!SendMessageW(status, SB_GETRECT, 3, (LPARAM)&part));
    CHECK(!SendMessageW(status, SB_SETTEXTW, 3, (LPARAM)L"bad"));
    CHECK(!SendMessageW(status, SB_GETTEXTLENGTHW, 256, 0));
    CHECK(!SendMessageW(status, SB_SETTEXTW, 1 | SBT_OWNERDRAW, 1));
    CHECK(!SendMessageW(status, SB_SETTEXTW, 1, 1));
    CHECK(SendMessageW(status, SB_GETTEXTW, 1, (LPARAM)text) == MAKELONG(1, SBT_POPOUT));
    CHECK(!SendMessageW(status, SB_GETTEXTW, 1, 1));
    CHECK(!SendMessageW(status, SB_GETBORDERS, 0, 1));
    CHECK(SendMessageW(status, SB_SETTEXTW, 2, 0));
    text[0] = 'X';
    CHECK(SendMessageW(status, SB_GETTEXTW, 2, (LPARAM)text) == 0 && text[0] == 0);
    CHECK(SendMessageW(status, SB_SETTEXTW, SB_SIMPLEID, (LPARAM)L"Help"));
    CHECK(!SendMessageW(status, SB_ISSIMPLE, 0, 0));
    SendMessageW(status, SB_SIMPLE, TRUE, 0);
    CHECK(SendMessageW(status, SB_ISSIMPLE, 0, 0) && changes == 1);
    SendMessageW(status, SB_SIMPLE, TRUE, 0);
    CHECK(changes == 1);
    CHECK(SendMessageW(status, SB_GETTEXTW, SB_SIMPLEID, (LPARAM)text) == 4 && text[0] == 'H');
    SendMessageW(status, SB_SIMPLE, FALSE, 0);
    CHECK(changes == 2 && SendMessageW(status, SB_GETTEXTW, 1, (LPARAM)text) == MAKELONG(1, SBT_POPOUT));
    CHECK(SetWindowTextW(status, L"New"));
    CHECK(GetWindowTextW(status, text, 3) == 2 && text[0] == 'N' && text[2] == 0);
    CHECK(SendMessageW(status, SB_GETTEXTLENGTHW, 0, 0) == 3);
    SendMessageW(status, SB_SETMINHEIGHT, 30, 0);
    MoveWindow(parent, 0, 0, 500, 300, TRUE);
    SendMessageW(status, WM_SIZE, 0, 0);
    CHECK(GetClientRect(parent, &client) && GetWindowRect(status, &bar));
    CHECK(bar.right - bar.left == client.right && bar.bottom - bar.top >= 30);
    CHECK(UpdateWindow(parent) && UpdateWindow(status));
    HDC dc = GetDC(status);
    CHECK(dc && GetPixel(dc, 0, 0) == GetSysColor(COLOR_BTNFACE));
    CHECK(GetPixel(dc, 0, borders[1]) == GetSysColor(COLOR_BTNSHADOW));
    CHECK(ReleaseDC(status, dc));
    HWND a = CreateStatusWindowA(WS_CHILD, "caf\xe9", parent, 102);
    CHECK(a && !IsWindowUnicode(a));
    CHECK(SendMessageW(a, SB_GETTEXTW, 0, (LPARAM)text) == 4 && text[3] == 0xe9);
    HWND direct = CreateWindowExW(0, STATUSCLASSNAMEW, NULL, WS_CHILD | CCS_TOP, 99, 99, 5, 5, parent, (HMENU)103, wc.hInstance, NULL);
    CHECK(direct && GetWindowRect(direct, &bar));
    POINT top = {bar.left, bar.top}; MapWindowPoints(NULL, parent, &top, 1);
    CHECK(top.x == 0 && top.y == 0 && bar.right - bar.left == client.right);
    CHECK(!CreateStatusWindowW(WS_CHILD, (WCHAR *)1, parent, 104) && GetLastError() == ERROR_NOACCESS);
    CHECK(!CreateStatusWindowW(WS_CHILD, NULL, (HWND)1, 104) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!CreateWindowExW(0, L"MissingStatusClass", NULL, WS_CHILD, 0, 0, 10, 10, parent, NULL, wc.hInstance, NULL));
    CHECK(GetLastError() == ERROR_CANNOT_FIND_WND_CLASS);
    CHECK(DestroyWindow(parent) && !IsWindow(status) && !IsWindow(a) && !IsWindow(direct));
    return 42;
}
