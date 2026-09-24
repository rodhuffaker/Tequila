#include <windows.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
static int result = 99;
static LRESULT CALLBACK proc(HWND w, UINT m, WPARAM wp, LPARAM lp) {
    if (m == WM_LBUTTONDOWN) {
        HMENU menu = CreatePopupMenu();
        CHECK(AppendMenuA(menu, MF_STRING, 77, "Choose"));
        int selected = TrackPopupMenu(menu, TPM_RETURNCMD, 40, 40, 0, w, NULL);
        int escaped = TrackPopupMenu(menu, TPM_RETURNCMD, 40, 40, 0, w, NULL);
        int outside = TrackPopupMenu(menu, TPM_RETURNCMD, 40, 40, 0, w, NULL);
        result = (selected == 77 && escaped == 0 && outside == 0) ? 0 : 98;
        DestroyMenu(menu); DestroyWindow(w); return 0;
    }
    if (m == WM_DESTROY) { PostQuitMessage(0); return 0; }
    return DefWindowProcA(w, m, wp, lp);
}
int entry(void) {
    WNDCLASSA cls = {0}; cls.lpfnWndProc = proc; cls.lpszClassName = "TrackMenu";
    CHECK(RegisterClassA(&cls));
    HWND w = CreateWindowExA(0, "TrackMenu", "Track", WS_OVERLAPPEDWINDOW, 0, 0, 300, 200, NULL, NULL, NULL, NULL);
    CHECK(w); ShowWindow(w, SW_SHOW); UpdateWindow(w);
    MSG msg; while (GetMessageA(&msg, NULL, 0, 0) > 0) DispatchMessageA(&msg);
    return result;
}
