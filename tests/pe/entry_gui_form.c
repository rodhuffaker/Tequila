/*
 * An ordinary Win32 program that uses a dialog of standard controls, the
 * second meant to be looked at (after entry_gui_hello) and the first to
 * take input through real controls (TQ47): a registration form (a name, a
 * plan chosen from a list, a check box, two radio buttons, OK and Cancel,
 * its default button OK) run
 * with DialogBoxParam, then a window that shows what was entered and stays
 * until it is closed. Cancel (or closing the form) exits with 3; closing the
 * result window exits with 0. Nothing in it knows about Tequila.
 */
#include <stdint.h>

typedef void *HANDLE;
typedef void *HWND;
typedef void *HDC;
typedef void *HGDIOBJ;
typedef unsigned DWORD;
typedef unsigned UINT;
typedef int BOOL;
typedef uint64_t WPARAM;
typedef int64_t LPARAM;
typedef int64_t LRESULT;
typedef int64_t INT_PTR;
typedef unsigned short ATOM;
typedef unsigned short WCHAR;
typedef LRESULT(__stdcall *WNDPROC)(HWND, UINT, WPARAM, LPARAM);
typedef INT_PTR(__stdcall *DLGPROC)(HWND, UINT, WPARAM, LPARAM);

typedef struct {
    UINT cbSize, style;
    WNDPROC lpfnWndProc;
    int cbClsExtra, cbWndExtra;
    HANDLE hInstance, hIcon, hCursor;
    HGDIOBJ hbrBackground;
    const WCHAR *lpszMenuName, *lpszClassName;
    HANDLE hIconSm;
} WNDCLASSEXW;
typedef struct { int32_t left, top, right, bottom; } RECT;
typedef struct { HDC hdc; BOOL fErase; RECT rcPaint; BOOL fRestore, fIncUpdate; unsigned char rgbReserved[32]; } PAINTSTRUCT;
typedef struct { HWND hwnd; UINT message; WPARAM wParam; LPARAM lParam; DWORD time; int32_t x, y; DWORD lPrivate; } MSG;

__declspec(dllimport) void __stdcall ExitProcess(DWORD code);
__declspec(dllimport) ATOM __stdcall RegisterClassExW(const WNDCLASSEXW *wc);
__declspec(dllimport) HWND __stdcall CreateWindowExW(DWORD ex, const WCHAR *cls, const WCHAR *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) BOOL __stdcall ShowWindow(HWND hwnd, int cmd);
__declspec(dllimport) LRESULT __stdcall DefWindowProcW(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) BOOL __stdcall GetMessageW(MSG *msg, HWND hwnd, UINT min, UINT max);
__declspec(dllimport) BOOL __stdcall TranslateMessage(const MSG *msg);
__declspec(dllimport) LRESULT __stdcall DispatchMessageW(const MSG *msg);
__declspec(dllimport) void __stdcall PostQuitMessage(int code);
__declspec(dllimport) HDC __stdcall BeginPaint(HWND hwnd, PAINTSTRUCT *ps);
__declspec(dllimport) BOOL __stdcall EndPaint(HWND hwnd, const PAINTSTRUCT *ps);
__declspec(dllimport) BOOL __stdcall SetWindowTextW(HWND hwnd, const WCHAR *text);
__declspec(dllimport) INT_PTR __stdcall DialogBoxParamW(HANDLE inst, const WCHAR *name, HWND parent, DLGPROC proc, LPARAM param);
__declspec(dllimport) BOOL __stdcall EndDialog(HWND dlg, INT_PTR result);
__declspec(dllimport) UINT __stdcall GetDlgItemTextW(HWND dlg, int id, WCHAR *buf, int max);
__declspec(dllimport) UINT __stdcall IsDlgButtonChecked(HWND dlg, int id);
__declspec(dllimport) BOOL __stdcall CheckRadioButton(HWND dlg, int first, int last, int checked);
__declspec(dllimport) LRESULT __stdcall SendDlgItemMessageW(HWND dlg, int id, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) BOOL __stdcall TextOutW(HDC hdc, int x, int y, const WCHAR *text, int count);

#define WM_DESTROY 0x0002
#define WM_PAINT 0x000F
#define WM_INITDIALOG 0x0110
#define WM_COMMAND 0x0111
#define WS_OVERLAPPEDWINDOW 0x00CF0000u
#define WS_VISIBLE 0x10000000u
#define CW_USEDEFAULT ((int)0x80000000)
#define COLOR_WINDOW 5
#define CB_GETCURSEL 0x147
#define CB_GETLBTEXT 0x148
#define CB_ADDSTRING 0x143
#define CB_SETCURSEL 0x14E
#define LB_ADDSTRING 0x180
#define LB_SETCURSEL 0x186
#define LB_GETCURSEL 0x188
#define LB_GETTEXT 0x189
#define IDOK 1
#define IDCANCEL 2
#define MAKEINT(n) ((const WCHAR *)(uintptr_t)(n))

static const WCHAR empty[] = {0};
static WCHAR name[64], plan[32], billing[32];
static int subscribed, large;

static int lines(WCHAR *out, const WCHAR *a, const WCHAR *b, const WCHAR *c) {
    int n = 0;
    for (const WCHAR *p = a; *p; p++) out[n++] = *p;
    for (const WCHAR *p = b; *p; p++) out[n++] = *p;
    for (const WCHAR *p = c; *p; p++) out[n++] = *p;
    out[n] = 0;
    return n;
}

static INT_PTR __stdcall form_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    (void)l;
    switch (m) {
    case WM_INITDIALOG: {
        static const WCHAR plans[3][5] = {{'F', 'r', 'e', 'e', 0}, {'P', 'r', 'o', 0}, {'T', 'e', 'a', 'm', 0}};
        for (int i = 0; i < 3; i++) SendDlgItemMessageW(h, 507, LB_ADDSTRING, 0, (LPARAM)plans[i]);
        SendDlgItemMessageW(h, 507, LB_SETCURSEL, 0, 0);
        static const WCHAR terms[2][8] = {{'M', 'o', 'n', 't', 'h', 'l', 'y', 0}, {'Y', 'e', 'a', 'r', 'l', 'y', 0, 0}};
        for (int i = 0; i < 2; i++) SendDlgItemMessageW(h, 509, CB_ADDSTRING, 0, (LPARAM)terms[i]);
        SendDlgItemMessageW(h, 509, CB_SETCURSEL, 0, 0);
        CheckRadioButton(h, 505, 506, 505);
        return 1; /* the focus goes to the name */
    }
    case WM_COMMAND:
        if ((w & 0xFFFF) == IDOK) {
            GetDlgItemTextW(h, 502, name, 64);
            subscribed = IsDlgButtonChecked(h, 503) == 1;
            large = IsDlgButtonChecked(h, 506) == 1;
            LRESULT chosen = SendDlgItemMessageW(h, 507, LB_GETCURSEL, 0, 0);
            if (chosen >= 0) SendDlgItemMessageW(h, 507, LB_GETTEXT, (WPARAM)chosen, (LPARAM)plan);
            chosen = SendDlgItemMessageW(h, 509, CB_GETCURSEL, 0, 0);
            if (chosen >= 0) SendDlgItemMessageW(h, 509, CB_GETLBTEXT, (WPARAM)chosen, (LPARAM)billing);
            EndDialog(h, IDOK);
            return 1;
        }
        if ((w & 0xFFFF) == IDCANCEL) {
            EndDialog(h, IDCANCEL);
            return 1;
        }
        break;
    }
    return 0;
}

static LRESULT __stdcall result_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_PAINT) {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(h, &ps);
        static const WCHAR hello[] = {'W', 'e', 'l', 'c', 'o', 'm', 'e', ',', ' ', 0};
        WCHAR text[96];
        int n = lines(text, hello, name, empty);
        TextOutW(dc, 8, 8, text, n);
        EndPaint(h, &ps);
        return 0;
    }
    if (m == WM_DESTROY) {
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(h, m, w, l);
}

unsigned entry(void) {
    if (DialogBoxParamW(0, MAKEINT(100), 0, form_proc, 0) != IDOK) ExitProcess(3);

    static const WCHAR cls[] = {'R', 'e', 's', 'u', 'l', 't', 0};
    WNDCLASSEXW wc = {0};
    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = result_proc;
    wc.hbrBackground = (HGDIOBJ)(uintptr_t)(COLOR_WINDOW + 1);
    wc.lpszClassName = cls;
    RegisterClassExW(&wc);

    static const WCHAR head[] = {'R', 'e', 'g', 'i', 's', 't', 'e', 'r', 'e', 'd', ':', ' ', 0};
    static const WCHAR yes[] = {',', ' ', 's', 'u', 'b', 's', 'c', 'r', 'i', 'b', 'e', 'd', 0};
    static const WCHAR no[] = {',', ' ', 'n', 'o', 't', ' ', 's', 'u', 'b', 's', 'c', 'r', 'i', 'b', 'e', 'd', 0};
    static const WCHAR big[] = {',', ' ', 'L', 'a', 'r', 'g', 'e', 0};
    static const WCHAR small[] = {',', ' ', 'S', 'm', 'a', 'l', 'l', 0};
    WCHAR title[160], rest[96];
    static const WCHAR comma[] = {',', ' ', 0};
    WCHAR plan_part[80];
    lines(rest, name, subscribed ? yes : no, large ? big : small);
    int n = lines(plan_part, comma, plan, empty);
    for (const WCHAR *p = comma; *p; p++) plan_part[n++] = *p;
    for (const WCHAR *p = billing; *p; p++) plan_part[n++] = *p;
    plan_part[n] = 0;
    lines(title, head, rest, plan_part);

    HWND w = CreateWindowExW(0, cls, title, WS_OVERLAPPEDWINDOW | WS_VISIBLE, 40, 40, 320, 120, 0, 0, 0, 0);
    if (!w) ExitProcess(4);
    MSG msg;
    while (GetMessageW(&msg, 0, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    ExitProcess(0);
    return 0;
}
