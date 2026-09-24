#include <windows.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
static int result = 99;
static int client_click = 0;
static int enters, leaves, inits, popups, uninits, closes, bad_notice;
static LRESULT CALLBACK proc(HWND w, UINT m, WPARAM wp, LPARAM lp) {
    if (m == WM_ENTERMENULOOP) {enters++; if(wp) bad_notice=1; return 0;}
    if (m == WM_EXITMENULOOP) {leaves++;return 0;}
    if (m == WM_INITMENU) {inits++; if((HMENU)wp!=GetMenu(w)) bad_notice=2; return 0;}
    if (m == WM_INITMENUPOPUP) {popups++; if(lp!=0) bad_notice=3; EnableMenuItem((HMENU)wp,102,MF_GRAYED); return 0;}
    if (m == WM_UNINITMENUPOPUP) {uninits++;return 0;}
    if (m == WM_MENUSELECT && HIWORD(wp)==0xffff && lp==0) {closes++;return 0;}
    if (m == WM_LBUTTONDOWN) { client_click = ((short)LOWORD(lp) == 200 && (short)HIWORD(lp) == 31); return 0; }
    if (m == WM_COMMAND) {
        result = (wp == 101 && lp == 0 && client_click && !bad_notice && enters==2 && leaves==2 && inits==2 && popups==2 && uninits==2 && closes==2) ? 0 : 98;
        DestroyWindow(w); return 0;
    }
    if (m == WM_TIMER) { result = 97; DestroyWindow(w); return 0; }
    if (m == WM_DESTROY) { PostQuitMessage(0); return 0; }
    if (m == WM_PAINT) {
        PAINTSTRUCT ps; HDC dc = BeginPaint(w, &ps);
        FillRect(dc, &ps.rcPaint, (HBRUSH)(COLOR_WINDOW+1)); EndPaint(w,&ps); return 0;
    }
    return DefWindowProcA(w,m,wp,lp);
}
int entry(void) {
    WNDCLASSA cls = {0}; cls.lpfnWndProc = proc; cls.lpszClassName = "MenuUI";
    CHECK(RegisterClassA(&cls));
    HMENU menu = CreateMenu(), sub = CreatePopupMenu();
    CHECK(AppendMenuA(sub, MF_STRING, 101, "Open"));
    CHECK(AppendMenuA(sub, MF_STRING, 102, "Disabled"));
    CHECK(AppendMenuA(menu, MF_POPUP, (UINT_PTR)sub, "&File"));
    HWND w = CreateWindowExA(0, "MenuUI", "Menu UI", WS_OVERLAPPEDWINDOW, 0,0,300,200,NULL,menu,NULL,NULL);
    CHECK(w && GetMenu(w) == menu);
    RECT with, without; CHECK(GetClientRect(w,&with));
    CHECK(SetMenu(w,NULL) && GetMenu(w)==NULL && IsMenu(menu));
    CHECK(GetClientRect(w,&without) && without.bottom == with.bottom+19);
    HMENU replacement = CreateMenu();
    CHECK(SetMenu(w,replacement) && IsMenu(menu));
    CHECK(SetMenu(w,menu) && IsMenu(replacement) && DrawMenuBar(w));
    CHECK(DestroyMenu(replacement));
    CHECK(!SetMenu(w,(HMENU)1234) && GetMenu(w)==menu);
    ShowWindow(w,SW_SHOW); UpdateWindow(w);
    CHECK(SetTimer(w,1,3000,NULL));
    MSG msg; while(GetMessageA(&msg,NULL,0,0)>0) {TranslateMessage(&msg);DispatchMessageA(&msg);}
    CHECK(!IsMenu(menu) && !IsMenu(sub));
    return result;
}
