#include <windows.h>
#include <commctrl.h>
#include <stddef.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
_Static_assert(sizeof(REBARBANDINFOW) == 128 && sizeof(REBARBANDINFOA) == 128, "Win64 size");
_Static_assert(offsetof(REBARBANDINFOW, lpText) == 24 && offsetof(REBARBANDINFOW, hwndChild) == 40 && offsetof(REBARBANDINFOW, lParam) == 96 && offsetof(REBARBANDINFOW, cxHeader) == 104, "Win64 offsets");
_Static_assert(REBARBANDINFOW_V3_SIZE == 76 && REBARBANDINFOW_V6_SIZE == 108, "Win64 prefixes");
static unsigned heights, commands, notices;
static HWND destroy_bar, edit_bar;
static LRESULT CALLBACK parent_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_COMMAND && LOWORD(w) == 301) ++commands;
    if (m == WM_NOTIFY) {
        NMHDR *hdr = (NMHDR *)l;
        if (hdr->code == RBN_HEIGHTCHANGE) {
            ++heights;
            if (destroy_bar == hdr->hwndFrom) {
                destroy_bar = NULL;
                DestroyWindow(hdr->hwndFrom);
            }
            if (edit_bar == hdr->hwndFrom) {
                edit_bar = NULL;
                REBARBANDINFOW info = {0}; info.cbSize = sizeof(info); info.fMask = RBBIM_CHILDSIZE;
                info.cxMinChild = 30; info.cyMinChild = 35;
                SendMessageW(hdr->hwndFrom, RB_SETBANDINFOW, 0, (LPARAM)&info);
            }
        } else if (hdr->code == 1234 && hdr->idFrom == 301) ++notices;
    }
    return DefWindowProcW(h, m, w, l);
}
int entry(void) {
    WNDCLASSW wc = {0}; wc.lpfnWndProc = parent_proc; wc.lpszClassName = L"RebarParent"; wc.hInstance = GetModuleHandleW(NULL);
    CHECK(RegisterClassW(&wc));
    HWND parent = CreateWindowExW(0, wc.lpszClassName, L"Rebar", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 0, 0, 600, 320, NULL, NULL, wc.hInstance, NULL);
    CHECK(parent);
    HWND bar = CreateWindowExW(0, REBARCLASSNAMEW, NULL, WS_CHILD | WS_VISIBLE | CCS_TOP, 33, 44, 5, 5, parent, (HMENU)201, wc.hInstance, NULL);
    CHECK(bar && GetDlgItem(parent, 201) == bar);
    CHECK(SendMessageW(bar, RB_GETBANDCOUNT, 0, 0) == 0 && SendMessageW(bar, RB_GETROWCOUNT, 0, 0) == 0 && SendMessageW(bar, RB_GETBARHEIGHT, 0, 0) == 0);
    REBARINFO ri = {0}; ri.cbSize = sizeof(ri);
    CHECK(SendMessageW(bar, RB_SETBARINFO, 0, (LPARAM)&ri));
    ri.fMask = RBIM_IMAGELIST; ri.himl = (HIMAGELIST)1;
    CHECK(!SendMessageW(bar, RB_SETBARINFO, 0, (LPARAM)&ri));
    CHECK(SendMessageW(bar, RB_GETBARINFO, 0, (LPARAM)&ri) && !ri.himl);
    ri.cbSize = 8;
    CHECK(!SendMessageW(bar, RB_SETBARINFO, 0, (LPARAM)&ri));
    CHECK(!SendMessageW(bar, RB_SETBARINFO, 0, 1));
    HWND child = CreateWindowExW(0, L"BUTTON", L"One", WS_CHILD | WS_VISIBLE, 0, 0, 40, 20, bar, (HMENU)301, wc.hInstance, NULL);
    HWND child2 = CreateWindowExW(0, L"STATIC", L"Two", WS_CHILD | WS_VISIBLE, 0, 0, 40, 20, bar, (HMENU)302, wc.hInstance, NULL);
    CHECK(child && child2);
    REBARBANDINFOW b = {0}; b.cbSize = sizeof(b);
    b.fMask = RBBIM_STYLE | RBBIM_TEXT | RBBIM_CHILD | RBBIM_CHILDSIZE | RBBIM_SIZE | RBBIM_ID | RBBIM_LPARAM;
    b.fStyle = RBBS_NOGRIPPER; b.lpText = L"Tools"; b.hwndChild = child;
    b.cxMinChild = 30; b.cyMinChild = 20; b.cx = 200; b.wID = 10; b.lParam = (LPARAM)0x123456789abcdef0ULL;
    CHECK(SendMessageW(bar, RB_INSERTBANDW, (WPARAM)-1, (LPARAM)&b));
    CHECK(heights > 0 && SendMessageW(bar, RB_GETBANDCOUNT, 0, 0) == 1);
    CHECK(!SendMessageW(bar, RB_INSERTBANDW, (WPARAM)-1, (LPARAM)&b));
    b.hwndChild = child2; b.wID = 20; b.fStyle = RBBS_BREAK; b.lpText = L"\x03a9";
    CHECK(SendMessageW(bar, RB_INSERTBANDW, 1, (LPARAM)&b));
    CHECK(SendMessageW(bar, RB_GETROWCOUNT, 0, 0) == 2);
    CHECK(SendMessageW(bar, RB_IDTOINDEX, 20, 0) == 1 && SendMessageW(bar, RB_IDTOINDEX, 99, 0) == -1);
    RECT r0, r1, child_rect;
    CHECK(SendMessageW(bar, RB_GETRECT, 0, (LPARAM)&r0) && SendMessageW(bar, RB_GETRECT, 1, (LPARAM)&r1));
    CHECK(r0.top == 0 && r1.top >= r0.bottom && r0.right - r0.left == 200);
    CHECK(SendMessageW(bar, RB_GETROWHEIGHT, 0, 0) == r0.bottom - r0.top);
    CHECK(SendMessageW(bar, RB_GETBARHEIGHT, 0, 0) == r1.bottom);
    CHECK(GetWindowRect(child, &child_rect));
    POINT pt = {child_rect.left, child_rect.top}; MapWindowPoints(NULL, bar, &pt, 1);
    CHECK(pt.x > r0.left && pt.y >= r0.top && child_rect.right - child_rect.left >= 30);
    WCHAR text[16]; REBARBANDINFOW out = {0}; out.cbSize = sizeof(out);
    out.fMask = RBBIM_TEXT | RBBIM_ID | RBBIM_CHILD | RBBIM_CHILDSIZE | RBBIM_LPARAM | RBBIM_SIZE;
    out.lpText = text; out.cch = 16;
    CHECK(SendMessageW(bar, RB_GETBANDINFOW, 1, (LPARAM)&out) && text[0] == 0x03a9 && text[1] == 0);
    CHECK(out.wID == 20 && out.hwndChild == child2 && out.cxMinChild == 30 && out.lParam == b.lParam && out.cx == 200);
    REBARBANDINFOA a = {0}; a.cbSize = REBARBANDINFOA_V3_SIZE; a.fMask = RBBIM_TEXT | RBBIM_ID; a.lpText = "caf\xe9"; a.wID = 20;
    CHECK(SendMessageA(bar, RB_SETBANDINFOA, 1, (LPARAM)&a));
    out.cch = 3;
    CHECK(SendMessageW(bar, RB_GETBANDINFOW, 1, (LPARAM)&out) && text[0] == 'c' && text[1] == 'a' && text[2] == 0);
    char ansi[16]; a.lpText = ansi; a.cch = 16;
    CHECK(SendMessageA(bar, RB_GETBANDINFOA, 1, (LPARAM)&a) && (unsigned char)ansi[3] == 0xe9 && ansi[4] == 0);
    a.cbSize = REBARBANDINFOA_V3_SIZE; a.fMask = RBBIM_LPARAM;
    CHECK(!SendMessageA(bar, RB_SETBANDINFOA, 1, (LPARAM)&a));
    b.cbSize = 3;
    CHECK(!SendMessageW(bar, RB_SETBANDINFOW, 1, (LPARAM)&b));
    b.cbSize = sizeof(b); b.fMask = RBBIM_TEXT; b.lpText = (WCHAR *)1;
    CHECK(!SendMessageW(bar, RB_SETBANDINFOW, 1, (LPARAM)&b));
    CHECK(!SendMessageW(bar, RB_SETBANDINFOW, 1, 1));
    CHECK(!SendMessageW(bar, RB_GETBANDINFOW, 99, (LPARAM)&out));
    CHECK(!SendMessageW(bar, RB_GETRECT, 0, 1));
    b.fMask = RBBIM_CHILD; b.hwndChild = parent;
    CHECK(!SendMessageW(bar, RB_SETBANDINFOW, 1, (LPARAM)&b));
    b.fMask = RBBIM_CHILDSIZE; b.cxMinChild = 0xffffffff;
    CHECK(!SendMessageW(bar, RB_SETBANDINFOW, 1, (LPARAM)&b));
    CHECK(SendMessageW(bar, RB_GETBANDCOUNT, 0, 0) == 2);
    CHECK(SendMessageW(bar, RB_SHOWBAND, 1, FALSE) && !IsWindowVisible(child2));
    CHECK(SendMessageW(bar, RB_GETROWCOUNT, 0, 0) == 1);
    CHECK(SendMessageW(bar, RB_SHOWBAND, 1, TRUE) && IsWindowVisible(child2));
    CHECK(SendMessageW(bar, RB_MOVEBAND, 1, 0));
    CHECK(SendMessageW(bar, RB_IDTOINDEX, 20, 0) == 0);
    CHECK(SendMessageW(bar, RB_MOVEBAND, 0, 1));
    SendMessageW(bar, WM_COMMAND, MAKEWPARAM(301, BN_CLICKED), (LPARAM)child);
    NMHDR hdr = {child, 301, 1234}; SendMessageW(bar, WM_NOTIFY, 301, (LPARAM)&hdr);
    CHECK(commands == 1 && notices == 1);
    CHECK(SendMessageW(bar, RB_SETBKCOLOR, 0, RGB(1, 2, 3)) == CLR_DEFAULT);
    CHECK(SendMessageW(bar, RB_GETBKCOLOR, 0, 0) == RGB(1, 2, 3));
    CHECK(UpdateWindow(parent) && UpdateWindow(bar));
    HDC dc = GetDC(bar);
    CHECK(dc && GetPixel(dc, 0, 0) == RGB(1, 2, 3));
    CHECK(ReleaseDC(bar, dc));
    MoveWindow(parent, 0, 0, 180, 320, TRUE); SendMessageW(bar, WM_SIZE, 0, 0);
    RECT client, bar_rect;
    CHECK(GetClientRect(parent, &client) && GetWindowRect(bar, &bar_rect));
    CHECK(bar_rect.right - bar_rect.left == client.right);
    CHECK(SendMessageW(bar, RB_DELETEBAND, 0, 0) && IsWindow(child));
    CHECK(SendMessageW(bar, RB_DELETEBAND, 0, 0) && IsWindow(child2));
    CHECK(SendMessageW(bar, RB_GETBANDCOUNT, 0, 0) == 0 && SendMessageW(bar, RB_GETBARHEIGHT, 0, 0) == 0);
    CHECK(!SendMessageW(bar, RB_DELETEBAND, 0, 0));
    // A parent may change band dimensions synchronously during notification.
    b = (REBARBANDINFOW){0}; b.cbSize = sizeof(b); b.fMask = RBBIM_CHILDSIZE; b.cxMinChild = 30; b.cyMinChild = 20;
    edit_bar = bar;
    CHECK(SendMessageW(bar, RB_INSERTBANDW, 0, (LPARAM)&b));
    CHECK(!edit_bar && SendMessageW(bar, RB_GETBARHEIGHT, 0, 0) >= 35);
    HWND other = CreateWindowExW(0, REBARCLASSNAMEW, NULL, WS_CHILD, 0, 0, 0, 0, parent, (HMENU)202, wc.hInstance, NULL);
    CHECK(other); destroy_bar = other;
    CHECK(SendMessageW(other, RB_INSERTBANDW, 0, (LPARAM)&b) && !IsWindow(other) && !destroy_bar);
    CHECK(DestroyWindow(parent) && !IsWindow(bar) && !IsWindow(child) && !IsWindow(child2));
    return 42;
}
