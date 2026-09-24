#include <windows.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
static int result=99, commands=0;
static LRESULT CALLBACK proc(HWND w,UINT m,WPARAM wp,LPARAM lp) {
    if(m==WM_COMMAND) {
        if(lp || (commands==0 && wp!=201) || (commands==1 && wp!=202) || (commands==2 && wp!=303)) {
            result=90;DestroyWindow(w);return 0;
        }
        if(++commands==3) {result=0;DestroyWindow(w);} return 0;
    }
    if(m==WM_KEYUP || m==WM_SYSKEYUP) {result=91;DestroyWindow(w);return 0;}
    if(m==WM_TIMER) {result=92;DestroyWindow(w);return 0;}
    if(m==WM_DESTROY) {PostQuitMessage(0);return 0;}
    if(m==WM_PAINT) {PAINTSTRUCT ps;HDC dc=BeginPaint(w,&ps);FillRect(dc,&ps.rcPaint,(HBRUSH)(COLOR_WINDOW+1));EndPaint(w,&ps);return 0;}
    return DefWindowProcA(w,m,wp,lp);
}
int entry(void) {
    WNDCLASSA cls={0};cls.lpfnWndProc=proc;cls.lpszClassName="MenuNavigation";
    CHECK(RegisterClassA(&cls));
    HMENU root=CreateMenu(),file=CreatePopupMenu(),recent=CreatePopupMenu();
    CHECK(AppendMenuA(recent,MF_STRING,201,"&First"));
    CHECK(AppendMenuA(recent,MF_STRING,202,"&Second"));
    CHECK(AppendMenuA(file,MF_GRAYED,999,"Disabled"));
    CHECK(AppendMenuA(file,MF_SEPARATOR,0,NULL));
    CHECK(AppendMenuA(file,MF_POPUP,(UINT_PTR)recent,"&Recent"));
    CHECK(AppendMenuA(root,MF_POPUP,(UINT_PTR)file,"&File"));
    CHECK(AppendMenuA(root,MF_STRING,303,"&Help"));
    HWND w=CreateWindowExA(0,"MenuNavigation","Menu navigation",WS_OVERLAPPEDWINDOW,0,0,400,250,NULL,root,NULL,NULL);
    CHECK(w);ShowWindow(w,SW_SHOW);UpdateWindow(w);CHECK(SetTimer(w,1,3000,NULL));
    MSG msg;while(GetMessageA(&msg,NULL,0,0)>0) {TranslateMessage(&msg);DispatchMessageA(&msg);}
    return result;
}
