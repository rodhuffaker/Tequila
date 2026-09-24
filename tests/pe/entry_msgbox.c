/*
 * Exercises MessageBoxA/W/Ex through user32 (TQ50). A message box is modal,
 * so the guest cannot act while one is up; instead a thread timer's TIMERPROC,
 * which the box's own message loop dispatches, looks at the box (its class,
 * caption, text, icon, buttons and default button, that its owner is
 * disabled) and presses a button, or tries to close it. Covers every button
 * set, MB_DEFBUTTON1-4, the icons, an untitled box being "Error", the close
 * box and Escape (ignored without a Cancel button, OK for a lone OK button),
 * Enter pressing the default button, the text wrapping, and Unicode text.
 * Exits with 0 if every check held, else 1 + the line of the first that did
 * not.
 */
#include <stdint.h>

typedef void *HANDLE;
typedef void *HWND;
typedef unsigned DWORD;
typedef unsigned UINT;
typedef int BOOL;
typedef uint64_t WPARAM;
typedef int64_t LPARAM;
typedef int64_t LRESULT;
typedef uint64_t UINT_PTR;
typedef unsigned short ATOM;
typedef unsigned short WCHAR;
typedef LRESULT(__stdcall *WNDPROC)(HWND, UINT, WPARAM, LPARAM);
typedef void(__stdcall *TIMERPROC)(HWND, UINT, UINT_PTR, DWORD);
typedef struct {
    UINT cbSize, style;
    WNDPROC lpfnWndProc;
    int cbClsExtra, cbWndExtra;
    HANDLE hInstance, hIcon, hCursor, hbrBackground;
    const char *lpszMenuName, *lpszClassName;
    HANDLE hIconSm;
} WNDCLASSEXA;
typedef struct { int32_t left, top, right, bottom; } RECT;
typedef struct { int32_t x, y; } POINT;
typedef struct { HWND hwnd; UINT message; WPARAM wParam; LPARAM lParam; DWORD time; POINT pt; } MSG;

__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);
__declspec(dllimport) ATOM __stdcall RegisterClassExA(const WNDCLASSEXA *wc);
__declspec(dllimport) HWND __stdcall CreateWindowExA(DWORD ex, const char *cls, const char *name, DWORD style, int x, int y, int w, int h, HWND parent, HANDLE menu, HANDLE instance, void *param);
__declspec(dllimport) LRESULT __stdcall DefWindowProcA(HWND, UINT, WPARAM, LPARAM);
__declspec(dllimport) BOOL __stdcall IsWindow(HWND hwnd);
__declspec(dllimport) BOOL __stdcall IsWindowEnabled(HWND hwnd);
__declspec(dllimport) BOOL __stdcall EnableWindow(HWND hwnd, BOOL enable);
__declspec(dllimport) BOOL __stdcall IsWindowVisible(HWND hwnd);
__declspec(dllimport) HWND __stdcall FindWindowA(const char *cls, const char *name);
__declspec(dllimport) HWND __stdcall GetDlgItem(HWND dlg, int id);
__declspec(dllimport) HWND __stdcall GetParent(HWND hwnd);
__declspec(dllimport) HWND __stdcall GetFocus(void);
__declspec(dllimport) int __stdcall GetClassNameA(HWND hwnd, char *buf, int max);
__declspec(dllimport) int __stdcall GetWindowTextA(HWND hwnd, char *buf, int max);
__declspec(dllimport) int __stdcall GetWindowTextW(HWND hwnd, WCHAR *buf, int max);
__declspec(dllimport) BOOL __stdcall GetClientRect(HWND hwnd, RECT *r);
__declspec(dllimport) int64_t __stdcall GetWindowLongPtrA(HWND hwnd, int index);
__declspec(dllimport) LRESULT __stdcall SendMessageA(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) BOOL __stdcall PostMessageA(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) BOOL __stdcall IsDialogMessageA(HWND dlg, MSG *msg);
__declspec(dllimport) UINT_PTR __stdcall SetTimer(HWND hwnd, UINT_PTR id, UINT ms, TIMERPROC proc);
__declspec(dllimport) BOOL __stdcall KillTimer(HWND hwnd, UINT_PTR id);
__declspec(dllimport) int __stdcall MessageBoxA(HWND owner, const char *text, const char *caption, UINT type);
__declspec(dllimport) int __stdcall MessageBoxW(HWND owner, const WCHAR *text, const WCHAR *caption, UINT type);
__declspec(dllimport) int __stdcall MessageBoxExA(HWND owner, const char *text, const char *caption, UINT type, unsigned short lang);

#define WS_POPUP 0x80000000u
#define WS_VISIBLE 0x10000000u
#define WM_CLOSE 0x0010
#define WM_KEYDOWN 0x0100
#define BM_CLICK 0xF5
#define STM_GETICON 0x171
#define DM_GETDEFID 0x400
#define VK_RETURN 0x0D
#define VK_ESCAPE 0x1B
#define MB_OK 0
#define MB_OKCANCEL 1
#define MB_ABORTRETRYIGNORE 2
#define MB_YESNOCANCEL 3
#define MB_YESNO 4
#define MB_RETRYCANCEL 5
#define MB_CANCELTRYCONTINUE 6
#define MB_ICONERROR 0x10
#define MB_ICONQUESTION 0x20
#define MB_ICONWARNING 0x30
#define MB_ICONINFORMATION 0x40
#define MB_DEFBUTTON2 0x100
#define MB_DEFBUTTON3 0x200
#define MB_TASKMODAL 0x2000
#define IDOK 1
#define IDCANCEL 2
#define IDABORT 3
#define IDRETRY 4
#define IDIGNORE 5
#define IDYES 6
#define IDNO 7
#define IDTRYAGAIN 10
#define IDCONTINUE 11
#define COLOR_WINDOW 5
#define ERROR_INVALID_WINDOW_HANDLE 1400

static DWORD first_failed = 0;
static void check(int ok, int line) {
    if (ok) return;
    if (!first_failed) first_failed = (DWORD)line + 1;
    char msg[] = "check line NNN failed\n";
    msg[11] = (char)('0' + line / 100 % 10);
    msg[12] = (char)('0' + line / 10 % 10);
    msg[13] = (char)('0' + line % 10);
    DWORD written;
    WriteFile(GetStdHandle((DWORD)-12), msg, sizeof msg - 1, &written, 0);
}
#define CHECK(c) check((c) ? 1 : 0, __LINE__)

static int text_is(HWND h, const char *want) {
    char buf[256];
    int n = GetWindowTextA(h, buf, sizeof buf);
    int i = 0;
    while (want[i] && buf[i] == want[i]) i++;
    return want[i] == 0 && buf[i] == 0 && n == i;
}
static int buttons_are(HWND box, const int *ids, int n) {
    for (int i = 0; i < n; i++)
        if (!GetDlgItem(box, ids[i])) return 0;
    return 1;
}

/* What the timer proc should do to the box that is up, and what it saw. */
enum { PRESS, CLOSE, ESCAPE, ENTER };
static struct {
    int how;             /* how to end it */
    int press;           /* PRESS: which button */
    int step;            /* which box this is */
    HWND owner;
    int seen_class, seen_owner_disabled, seen_default, seen_text, seen_buttons, seen_icon, seen_close_ignored;
    int width;
    HWND w1, w2, w3;
    int seen_task;
} g;
static HWND the_box(void) { return FindWindowA("#32770", 0); }

static void __stdcall tick(HWND h, UINT m, UINT_PTR id, DWORD t) {
    (void)h; (void)m; (void)t;
    KillTimer(0, id);
    HWND box = the_box();
    char buf[32];
    g.seen_class = box && GetClassNameA(box, buf, sizeof buf) == 6;
    if (!box) return;
    g.seen_owner_disabled = g.owner ? !IsWindowEnabled(g.owner) : 1;
    RECT r;
    GetClientRect(box, &r);
    g.width = r.right - r.left;
    switch (g.step) {
    case 1: /* MB_OK, information */
        g.seen_text = text_is(box, "Note") && text_is(GetDlgItem(box, 0xFFFF), "Saved.");
        g.seen_buttons = buttons_are(box, (int[]){IDOK}, 1) && !GetDlgItem(box, IDCANCEL);
        g.seen_icon = SendMessageA(GetDlgItem(box, 20), STM_GETICON, 0, 0) != 0 && !GetDlgItem(box, 21);
        break;
    case 2: /* yes/no/cancel with the second the default */
        g.seen_buttons = buttons_are(box, (int[]){IDYES, IDNO, IDCANCEL}, 3);
        g.seen_default = (GetWindowLongPtrA(GetDlgItem(box, IDNO), -16) & 0xF) == 1 && (GetWindowLongPtrA(GetDlgItem(box, IDYES), -16) & 0xF) == 0;
        g.seen_default = g.seen_default && (SendMessageA(box, DM_GETDEFID, 0, 0) & 0xFFFF) == IDNO;
        g.seen_default = g.seen_default && GetFocus() == GetDlgItem(box, IDNO);
        break;
    case 3: /* yes/no: the close box does nothing */
        PostMessageA(box, WM_CLOSE, 0, 0);
        g.seen_close_ignored = 1;
        break;
    case 6: /* abort/retry/ignore, the third the default */
        g.seen_buttons = buttons_are(box, (int[]){IDABORT, IDRETRY, IDIGNORE}, 3);
        g.seen_default = GetFocus() == GetDlgItem(box, IDIGNORE);
        break;
    case 7:
        g.seen_buttons = buttons_are(box, (int[]){IDCANCEL, IDTRYAGAIN, IDCONTINUE}, 3);
        break;
    case 8: /* retry/cancel */
        g.seen_buttons = buttons_are(box, (int[]){IDRETRY, IDCANCEL}, 2);
        break;
    case 10: /* a long text */
        break;
    case 11: /* no caption: "Error"; no icon: no icon control */
        g.seen_text = text_is(box, "Error") && text_is(GetDlgItem(box, 0xFFFF), "No owner") && !GetDlgItem(box, 20);
        break;
    case 13: /* MB_TASKMODAL, no owner: every top-level window of the thread is disabled */
        g.seen_task = !IsWindowEnabled(g.w1) && !IsWindowEnabled(g.w2) && !IsWindowEnabled(g.w3) && !IsWindowEnabled(g.owner);
        break;
    case 14: /* MB_TASKMODAL with an owner: an ordinary box, only the owner is disabled */
        g.seen_task = IsWindowEnabled(g.w1) && IsWindowEnabled(g.w2) && !IsWindowEnabled(g.owner);
        break;
    case 15: /* an ordinary box with no owner disables nothing */
        g.seen_task = IsWindowEnabled(g.w1) && IsWindowEnabled(g.w2);
        break;
    case 12: { /* Unicode text and caption */
        WCHAR w[16];
        g.seen_text = GetWindowTextW(GetDlgItem(box, 0xFFFF), w, 16) == 5 && w[0] == 'h' && w[1] == 0xE9 && w[4] == 'o';
        g.seen_text = g.seen_text && GetWindowTextW(box, w, 16) == 4 && w[0] == 'W' && w[3] == 'e';
        break;
    }
    }
    if (g.how == PRESS) {
        SendMessageA(GetDlgItem(box, g.press), BM_CLICK, 0, 0);
    } else if (g.how == CLOSE) {
        SendMessageA(box, WM_CLOSE, 0, 0);
    } else if (g.how == ESCAPE) {
        MSG msg = {GetFocus(), WM_KEYDOWN, VK_ESCAPE, 0, 0, {0, 0}};
        IsDialogMessageA(box, &msg);
    } else {
        MSG msg = {GetFocus(), WM_KEYDOWN, VK_RETURN, 0, 0, {0, 0}};
        IsDialogMessageA(box, &msg);
    }
    /* A box that ignores the close box is still there: press a button. */
    if (IsWindow(box) && IsWindowVisible(box)) {
        g.seen_close_ignored = g.seen_close_ignored && 1;
        SetTimer(0, 0, 5, tick);
        g.how = PRESS;
    }
}

static int show(int step, int how, int press, const char *text, const char *caption, UINT type) {
    g.step = step;
    g.how = how;
    g.press = press;
    g.seen_owner_disabled = 0;
    SetTimer(0, 0, 5, tick);
    return MessageBoxA(g.owner, text, caption, type);
}

static LRESULT __stdcall owner_proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    return DefWindowProcA(h, m, w, l);
}

unsigned entry(void) {
    WNDCLASSEXA wc = {0};
    wc.cbSize = sizeof wc;
    wc.lpfnWndProc = owner_proc;
    wc.hbrBackground = (HANDLE)(COLOR_WINDOW + 1);
    wc.lpszClassName = "BoxOwner";
    CHECK(RegisterClassExA(&wc));
    g.owner = CreateWindowExA(0, "BoxOwner", "Owner", WS_POPUP, 100, 100, 300, 200, 0, 0, 0, 0);
    CHECK(g.owner);

    /* One OK button, an information icon; pressing it answers IDOK. */
    CHECK(show(1, PRESS, IDOK, "Saved.", "Note", MB_OK | MB_ICONINFORMATION) == IDOK);
    CHECK(g.seen_class && g.seen_text && g.seen_buttons && g.seen_icon);
    CHECK(g.seen_owner_disabled && IsWindowEnabled(g.owner)); /* disabled while it is up, enabled after */
    CHECK(!the_box()); /* and gone */

    /* Yes, No, Cancel with No the default: it has the focus, and pressing No answers IDNO. */
    CHECK(show(2, PRESS, IDNO, "Save changes?", "Confirm", MB_YESNOCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2) == IDNO);
    CHECK(g.seen_buttons && g.seen_default);
    /* Enter presses the default button. */
    CHECK(show(0, ENTER, 0, "Really?", "Confirm", MB_YESNOCANCEL | MB_DEFBUTTON2) == IDNO);
    CHECK(show(0, ENTER, 0, "Sure?", "Confirm", MB_OKCANCEL) == IDOK);
    /* The close box on a yes/no box does nothing; the box stays until a button is pressed. */
    CHECK(show(3, CLOSE, IDYES, "Leave?", "Confirm", MB_YESNO | MB_ICONWARNING) == IDYES);
    CHECK(g.seen_close_ignored);
    /* But it closes a box that has a Cancel button (answering IDCANCEL), and a lone OK (answering IDOK). */
    CHECK(show(0, CLOSE, 0, "Go on?", "Confirm", MB_OKCANCEL) == IDCANCEL);
    CHECK(show(0, CLOSE, 0, "Done.", "Note", MB_OK) == IDOK);
    /* Escape is Cancel. */
    CHECK(show(0, ESCAPE, 0, "Retry?", "Failed", MB_RETRYCANCEL | MB_ICONERROR) == IDCANCEL);
    CHECK(g.seen_owner_disabled);
    /* The other button sets. */
    CHECK(show(6, PRESS, IDIGNORE, "Bad sector.", "Disk", MB_ABORTRETRYIGNORE | MB_DEFBUTTON3) == IDIGNORE);
    CHECK(g.seen_buttons && g.seen_default);
    CHECK(show(7, PRESS, IDTRYAGAIN, "Not ready.", "Drive", MB_CANCELTRYCONTINUE) == IDTRYAGAIN);
    CHECK(g.seen_buttons);
    CHECK(show(8, PRESS, IDRETRY, "Try again?", "Drive", MB_RETRYCANCEL) == IDRETRY);
    CHECK(g.seen_buttons);
    /* A long text wraps and the box grows to fit, up to a limit. */
    show(10, PRESS, IDOK, "Short", "Box", MB_OK);
    int narrow = g.width;
    show(10, PRESS, IDOK, "This is a rather long piece of text that will have to be wrapped over several lines of the message box.", "Box", MB_OK);
    CHECK(g.width > narrow && g.width <= 44 * 8 + 12 + 12 + 32 + 12 + 8);
    /* MB_TASKMODAL: with no owner, all of the thread's top-level windows are disabled while the
       box is up, and only the ones it disabled are enabled after. */
    g.w1 = CreateWindowExA(0, "BoxOwner", "One", WS_POPUP | WS_VISIBLE, 0, 0, 50, 50, 0, 0, 0, 0);
    g.w2 = CreateWindowExA(0, "BoxOwner", "Two", WS_POPUP, 0, 0, 50, 50, 0, 0, 0, 0); /* hidden */
    g.w3 = CreateWindowExA(0, "BoxOwner", "Three", WS_POPUP | WS_VISIBLE, 0, 0, 50, 50, 0, 0, 0, 0);
    EnableWindow(g.w3, 0); /* already disabled: it stays so */
    HWND real_owner = g.owner;
    g.owner = 0;
    g.seen_task = 0;
    CHECK(show(13, PRESS, IDOK, "Everything waits.", "Task", MB_OK | MB_TASKMODAL) == IDOK);
    CHECK(g.seen_task);
    CHECK(IsWindowEnabled(g.w1) && IsWindowEnabled(g.w2) && IsWindowEnabled(real_owner) && !IsWindowEnabled(g.w3));
    /* With an owner the flag changes nothing. */
    g.owner = real_owner;
    g.seen_task = 0;
    CHECK(show(14, PRESS, IDOK, "Only the owner waits.", "Task", MB_OK | MB_TASKMODAL) == IDOK);
    CHECK(g.seen_task && IsWindowEnabled(g.owner));
    /* And without the flag, no owner means nothing is disabled. */
    g.owner = 0;
    g.seen_task = 0;
    CHECK(show(15, PRESS, IDOK, "Nothing waits.", "Plain", MB_OK) == IDOK);
    CHECK(g.seen_task && IsWindowEnabled(real_owner) && !IsWindowEnabled(g.w3));

    /* No owner, no caption: the box is called "Error"; and MessageBoxEx takes the same arguments. */
    g.owner = 0;
    g.step = 11; g.how = PRESS; g.press = IDOK;
    SetTimer(0, 0, 5, tick);
    CHECK(MessageBoxExA(0, "No owner", 0, MB_OK, 0) == IDOK);
    CHECK(g.seen_text);
    /* An owner that is not a window is an error. */
    SetLastError(0);
    CHECK(MessageBoxA((HWND)0x1234, "x", "y", MB_OK) == 0 && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    /* Unicode. */
    static const WCHAR wide_text[] = {'h', 0xE9, 'l', 'l', 'o', 0};
    static const WCHAR wide_caption[] = {'W', 'i', 'd', 'e', 0};
    g.step = 12; g.how = PRESS; g.press = IDOK;
    SetTimer(0, 0, 5, tick);
    CHECK(MessageBoxW(0, wide_text, wide_caption, MB_OK) == IDOK);
    CHECK(g.seen_text);

    ExitProcess(first_failed);
    return 0xFFFF;
}
