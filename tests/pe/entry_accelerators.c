#include <windows.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
static HMENU root,popup;
static int commands, init, initpopup, mode, bad;
static LRESULT CALLBACK proc(HWND w,UINT m,WPARAM wp,LPARAM lp) {
    if(m==WM_INITMENU) {if((HMENU)wp!=root) bad=1;init++;return 0;}
    if(m==WM_INITMENUPOPUP) {
        if((HMENU)wp!=popup || lp!=0 || !init) bad=2;
        initpopup++;
        if(mode==1) EnableMenuItem(popup,101,MF_GRAYED);
        if(mode==2) DestroyWindow(w);
        if(mode==3) ExitProcess(77);
        return 0;
    }
    if(m==WM_COMMAND) {if(HIWORD(wp)!=1 || lp || (LOWORD(wp)!=101 && LOWORD(wp)!=102)) bad=3;commands++;return 0;}
    return DefWindowProcA(w,m,wp,lp);
}
int entry(void) {
    WNDCLASSA cls={0};cls.lpfnWndProc=proc;cls.lpszClassName="Accelerators";CHECK(RegisterClassA(&cls));
    root=CreateMenu();popup=CreatePopupMenu();CHECK(AppendMenuA(popup,MF_STRING,101,"Run"));CHECK(AppendMenuA(root,MF_POPUP,(UINT_PTR)popup,"File"));
    HWND w=CreateWindowExA(0,"Accelerators","",WS_OVERLAPPEDWINDOW,0,0,200,100,NULL,root,NULL,NULL);CHECK(w);
    ACCEL source[2]={{FVIRTKEY,'A',101},{0,'x',102}},copy[2];
    HACCEL table=CreateAcceleratorTableW(source,2);CHECK(table);
    CHECK(!CreateAcceleratorTableA(source,0));
    CHECK(CopyAcceleratorTableA(table,NULL,0)==2);
    CHECK(CopyAcceleratorTableW(table,copy,1)==1 && copy[0].key=='A' && copy[0].cmd==101);
    source[0].key='Z'; /* creation owns a copy */
    MSG msg={0};msg.hwnd=w;msg.message=WM_KEYDOWN;msg.wParam='A';
    CHECK(TranslateAcceleratorA(w,table,&msg) && commands==1 && init==1 && initpopup==1 && !bad);
    msg.message=WM_KEYUP;CHECK(!TranslateAcceleratorW(w,table,&msg) && commands==1);
    msg.message=WM_CHAR;msg.wParam='x';CHECK(TranslateAcceleratorW(w,table,&msg) && commands==2 && init==1);
    msg.message=WM_KEYDOWN;msg.wParam='Q';CHECK(!TranslateAcceleratorW(w,table,&msg));
    mode=1;msg.wParam='A';CHECK(TranslateAcceleratorW(w,table,&msg) && commands==2 && initpopup==2);
    mode=0;EnableMenuItem(popup,101,MF_ENABLED);
    HACCEL loaded=LoadAcceleratorsW(NULL,MAKEINTRESOURCEW(301));CHECK(loaded);
    CHECK(loaded==LoadAcceleratorsA(NULL,MAKEINTRESOURCEA(301)));
    CHECK(CopyAcceleratorTableW(loaded,copy,2)==2 && copy[1].key=='x');
    CHECK(TranslateAcceleratorW(w,loaded,&msg) && commands==3);
    CHECK(!DestroyAcceleratorTable(loaded));CHECK(DestroyAcceleratorTable(loaded));
    CHECK(!CopyAcceleratorTableA(loaded,NULL,0));
#ifdef EXIT_IN_CALLBACK
    mode=3;TranslateAcceleratorW(w,table,&msg);return 96;
#endif
    mode=2;CHECK(TranslateAcceleratorW(w,table,&msg) && commands==3 && !IsWindow(w));
    CHECK(DestroyAcceleratorTable(table) && !DestroyAcceleratorTable(table));
    CHECK(!bad);
    return 0;
}
