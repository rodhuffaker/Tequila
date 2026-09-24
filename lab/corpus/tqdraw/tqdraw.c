/*
 * Tequila Draw: a small drawing program written the ordinary way, as the
 * first application of the corpus (lab/corpus/README.md). It uses the Win32
 * API as programs of its kind do and nothing else: a menu and accelerators
 * from resources, a string table, an off-screen canvas that is drawn on and
 * copied to the window when it paints (so nothing drawn is lost when the
 * window is covered), mouse capture, a rubber-band preview for shapes,
 * one level of undo, a status line, an About box and a confirmation box.
 *
 * It does not use the C runtime, which Tequila does not provide yet (it
 * needs a TEB and msvcrt.dll): a two-line entry stub calls WinMain, and the
 * two functions the compiler may ask for (memset, memcpy) are here.
 */
#include <windows.h>
#include "tqdraw.h"

/* ---- what the compiler may call ---------------------------------------- */
void *memset(void *d, int c, size_t n) {
    volatile unsigned char *p = d;
    while (n--) *p++ = (unsigned char)c;
    return d;
}
void *memcpy(void *d, const void *s, size_t n) {
    volatile unsigned char *p = d;
    const unsigned char *q = s;
    while (n--) *p++ = *q++;
    return d;
}

#define CANVAS_W 640
#define CANVAS_H 400
#define STATUS_H 20

static HINSTANCE g_inst;
static HWND g_main;
static HDC g_canvas, g_undo;      /* memory device contexts */
static HBITMAP g_canvas_bmp, g_undo_bmp;
static int g_tool = IDM_PENCIL;
static int g_color = IDM_BLACK;
static BOOL g_dragging;
static POINT g_from, g_to;
static POINT g_mouse;

static COLORREF color_of(int id) {
    switch (id) {
    case IDM_RED: return RGB(200, 30, 30);
    case IDM_GREEN: return RGB(30, 150, 60);
    case IDM_BLUE: return RGB(30, 80, 200);
    default: return RGB(0, 0, 0);
    }
}

static void clear_canvas(HDC dc) {
    RECT r = {0, 0, CANVAS_W, CANVAS_H};
    FillRect(dc, &r, (HBRUSH)GetStockObject(WHITE_BRUSH));
}

/* Draws the current tool's shape from g_from to g_to on `dc`. */
static void draw_shape(HDC dc, int tool, POINT a, POINT b) {
    HPEN pen = CreatePen(PS_SOLID, 2, color_of(g_color));
    HGDIOBJ old_pen = SelectObject(dc, pen);
    HGDIOBJ old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
    switch (tool) {
    case IDM_LINE:
    case IDM_PENCIL:
        MoveToEx(dc, a.x, a.y, NULL);
        LineTo(dc, b.x, b.y);
        break;
    case IDM_RECT:
        Rectangle(dc, a.x, a.y, b.x, b.y);
        break;
    case IDM_ELLIPSE:
        Ellipse(dc, a.x, a.y, b.x, b.y);
        break;
    }
    SelectObject(dc, old_brush);
    SelectObject(dc, old_pen);
    DeleteObject(pen);
}

static int tool_string(int tool) {
    switch (tool) {
    case IDM_LINE: return IDS_TOOL_LINE;
    case IDM_RECT: return IDS_TOOL_RECT;
    case IDM_ELLIPSE: return IDS_TOOL_ELLIPSE;
    default: return IDS_TOOL_PENCIL;
    }
}

static void paint(HWND hwnd) {
    PAINTSTRUCT ps;
    HDC dc = BeginPaint(hwnd, &ps);
    RECT client;
    GetClientRect(hwnd, &client);
    /* The canvas, then the rubber band for the shape being dragged. */
    BitBlt(dc, 0, 0, CANVAS_W, CANVAS_H, g_canvas, 0, 0, SRCCOPY);
    if (g_dragging && g_tool != IDM_PENCIL) draw_shape(dc, g_tool, g_from, g_to);
    /* The status line. */
    RECT bar = {0, client.bottom - STATUS_H, client.right, client.bottom};
    FillRect(dc, &bar, (HBRUSH)GetSysColorBrush(COLOR_BTNFACE));
    char fmt[64], tool[32], text[128];
    LoadStringA(g_inst, IDS_STATUS, fmt, sizeof fmt);
    LoadStringA(g_inst, tool_string(g_tool), tool, sizeof tool);
    wsprintfA(text, fmt, tool, g_color - IDM_BLACK, (int)g_mouse.x, (int)g_mouse.y);
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, GetSysColor(COLOR_BTNTEXT));
    TextOutA(dc, 6, bar.top + 6, text, lstrlenA(text));
    EndPaint(hwnd, &ps);
}

static void choose(HWND hwnd, int first, int last, int id, int *what) {
    *what = id;
    CheckMenuRadioItem(GetMenu(hwnd), first, last, id, MF_BYCOMMAND);
    InvalidateRect(hwnd, NULL, FALSE);
}

static INT_PTR CALLBACK about_proc(HWND dlg, UINT msg, WPARAM w, LPARAM l) {
    (void)l;
    switch (msg) {
    case WM_INITDIALOG:
        return TRUE;
    case WM_COMMAND:
        if (LOWORD(w) == IDOK || LOWORD(w) == IDCANCEL) {
            EndDialog(dlg, LOWORD(w));
            return TRUE;
        }
        break;
    }
    return FALSE;
}

static LRESULT CALLBACK wnd_proc(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
    switch (msg) {
    case WM_CREATE: {
        HDC dc = GetDC(hwnd);
        g_canvas = CreateCompatibleDC(dc);
        g_canvas_bmp = CreateCompatibleBitmap(dc, CANVAS_W, CANVAS_H);
        SelectObject(g_canvas, g_canvas_bmp);
        g_undo = CreateCompatibleDC(dc);
        g_undo_bmp = CreateCompatibleBitmap(dc, CANVAS_W, CANVAS_H);
        SelectObject(g_undo, g_undo_bmp);
        ReleaseDC(hwnd, dc);
        clear_canvas(g_canvas);
        clear_canvas(g_undo);
        return 0;
    }
    case WM_PAINT:
        paint(hwnd);
        return 0;
    case WM_LBUTTONDOWN:
        SetCapture(hwnd);
        BitBlt(g_undo, 0, 0, CANVAS_W, CANVAS_H, g_canvas, 0, 0, SRCCOPY); /* what Undo goes back to */
        g_dragging = TRUE;
        g_from.x = g_to.x = (short)LOWORD(l);
        g_from.y = g_to.y = (short)HIWORD(l);
        return 0;
    case WM_MOUSEMOVE:
        g_mouse.x = (short)LOWORD(l);
        g_mouse.y = (short)HIWORD(l);
        if (g_dragging) {
            g_to = g_mouse;
            if (g_tool == IDM_PENCIL) {
                draw_shape(g_canvas, IDM_PENCIL, g_from, g_to);
                g_from = g_to;
            }
        }
        InvalidateRect(hwnd, NULL, FALSE);
        return 0;
    case WM_LBUTTONUP:
        if (g_dragging) {
            g_dragging = FALSE;
            ReleaseCapture();
            g_to.x = (short)LOWORD(l);
            g_to.y = (short)HIWORD(l);
            if (g_tool != IDM_PENCIL) draw_shape(g_canvas, g_tool, g_from, g_to);
            InvalidateRect(hwnd, NULL, FALSE);
        }
        return 0;
    case WM_COMMAND:
        switch (LOWORD(w)) {
        case IDM_PENCIL: case IDM_LINE: case IDM_RECT: case IDM_ELLIPSE:
            choose(hwnd, IDM_PENCIL, IDM_ELLIPSE, LOWORD(w), &g_tool);
            break;
        case IDM_BLACK: case IDM_RED: case IDM_GREEN: case IDM_BLUE:
            choose(hwnd, IDM_BLACK, IDM_BLUE, LOWORD(w), &g_color);
            break;
        case IDM_UNDO:
            BitBlt(g_canvas, 0, 0, CANVAS_W, CANVAS_H, g_undo, 0, 0, SRCCOPY);
            InvalidateRect(hwnd, NULL, FALSE);
            break;
        case IDM_NEW: {
            char ask[80], title[40];
            LoadStringA(g_inst, IDS_CLEAR_ASK, ask, sizeof ask);
            LoadStringA(g_inst, IDS_TITLE, title, sizeof title);
            if (MessageBoxA(hwnd, ask, title, MB_YESNO | MB_ICONQUESTION) == IDYES) {
                BitBlt(g_undo, 0, 0, CANVAS_W, CANVAS_H, g_canvas, 0, 0, SRCCOPY);
                clear_canvas(g_canvas);
                InvalidateRect(hwnd, NULL, FALSE);
            }
            break;
        }
        case IDM_ABOUT:
            DialogBoxParamA(g_inst, MAKEINTRESOURCEA(IDD_ABOUT), hwnd, about_proc, 0);
            break;
        case IDM_EXIT:
            DestroyWindow(hwnd);
            break;
        }
        return 0;
    case WM_DESTROY:
        DeleteDC(g_canvas);
        DeleteDC(g_undo);
        DeleteObject(g_canvas_bmp);
        DeleteObject(g_undo_bmp);
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(hwnd, msg, w, l);
}

int WINAPI WinMain(HINSTANCE inst, HINSTANCE prev, LPSTR cmd, int show) {
    (void)prev; (void)cmd;
    g_inst = inst;
    WNDCLASSEXA wc;
    memset(&wc, 0, sizeof wc);
    wc.cbSize = sizeof wc;
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = wnd_proc;
    wc.hInstance = inst;
    wc.hCursor = LoadCursorA(NULL, IDC_CROSS);
    wc.hbrBackground = (HBRUSH)GetStockObject(LTGRAY_BRUSH);
    wc.lpszMenuName = MAKEINTRESOURCEA(IDM_MENU);
    wc.lpszClassName = "TequilaDraw";
    if (!RegisterClassExA(&wc)) return 1;

    char title[40];
    LoadStringA(inst, IDS_TITLE, title, sizeof title);
    RECT r = {0, 0, CANVAS_W, CANVAS_H + STATUS_H};
    AdjustWindowRect(&r, WS_OVERLAPPEDWINDOW, TRUE);
    g_main = CreateWindowExA(0, "TequilaDraw", title, WS_OVERLAPPEDWINDOW,
                             CW_USEDEFAULT, CW_USEDEFAULT, r.right - r.left, r.bottom - r.top,
                             NULL, NULL, inst, NULL);
    if (!g_main) return 2;
    HACCEL accel = LoadAcceleratorsA(inst, MAKEINTRESOURCEA(IDA_ACCEL));
    ShowWindow(g_main, show);
    UpdateWindow(g_main);
    MSG msg;
    while (GetMessageA(&msg, NULL, 0, 0) > 0) {
        if (!TranslateAcceleratorA(g_main, accel, &msg)) {
            TranslateMessage(&msg);
            DispatchMessageA(&msg);
        }
    }
    return (int)msg.wParam;
}

/* The entry stub: what the C runtime's startup would have done. */
void __stdcall Start(void) {
    ExitProcess((UINT)WinMain(GetModuleHandleA(NULL), NULL, "", SW_SHOWDEFAULT));
}
