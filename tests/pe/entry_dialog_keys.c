/*
 * Menus on dialogs, and the dialog keyboard (TQ51): a DIALOG template with a
 * MENU (the bar, the window's size, SetMenu/GetMenu/DrawMenuBar, commands
 * from the menu reaching the dialog procedure, modal and modeless), and
 * IsDialogMessage's arrow keys (through a radio group, and where the control
 * asks for arrows itself) and mnemonics (Alt and a letter: a button is
 * pressed, a label passes the focus to the next control). The window is left
 * showing for the harness to work with the real menu. Exits with 0 if every
 * check held, else 1 + the line of the first that did not.
 */
#include <stdint.h>

typedef void *HANDLE;
typedef void *HWND;
typedef void *HMENU;
typedef unsigned DWORD;
typedef unsigned UINT;
typedef int BOOL;
typedef uint64_t WPARAM;
typedef int64_t LPARAM;
typedef int64_t LRESULT;
typedef int64_t INT_PTR;
typedef INT_PTR(__stdcall *DLGPROC)(HWND, UINT, WPARAM, LPARAM);
typedef struct { int32_t x, y; } POINT;
typedef struct { HWND hwnd; UINT message; WPARAM wParam; LPARAM lParam; DWORD time; POINT pt; } MSG;
typedef struct { int32_t left, top, right, bottom; } RECT;

__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);
__declspec(dllimport) BOOL __stdcall IsWindow(HWND hwnd);
__declspec(dllimport) BOOL __stdcall DestroyWindow(HWND hwnd);
__declspec(dllimport) HWND __stdcall GetFocus(void);
__declspec(dllimport) HWND __stdcall SetFocus(HWND hwnd);
__declspec(dllimport) BOOL __stdcall GetClientRect(HWND hwnd, RECT *r);
__declspec(dllimport) BOOL __stdcall GetWindowRect(HWND hwnd, RECT *r);
__declspec(dllimport) LRESULT __stdcall SendMessageA(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) BOOL __stdcall PostMessageA(HWND hwnd, UINT m, WPARAM w, LPARAM l);
__declspec(dllimport) BOOL __stdcall PeekMessageA(MSG *msg, HWND hwnd, UINT min, UINT max, UINT remove);
__declspec(dllimport) BOOL __stdcall GetMessageA(MSG *msg, HWND hwnd, UINT min, UINT max);
__declspec(dllimport) BOOL __stdcall TranslateMessage(const MSG *msg);
__declspec(dllimport) LRESULT __stdcall DispatchMessageA(const MSG *msg);
__declspec(dllimport) HWND __stdcall CreateDialogParamA(HANDLE inst, const char *name, HWND parent, DLGPROC proc, LPARAM param);
__declspec(dllimport) INT_PTR __stdcall DialogBoxParamA(HANDLE inst, const char *name, HWND parent, DLGPROC proc, LPARAM param);
__declspec(dllimport) BOOL __stdcall EndDialog(HWND dlg, INT_PTR result);
__declspec(dllimport) BOOL __stdcall IsDialogMessageA(HWND dlg, MSG *msg);
__declspec(dllimport) HWND __stdcall GetDlgItem(HWND dlg, int id);
__declspec(dllimport) UINT __stdcall IsDlgButtonChecked(HWND dlg, int id);
__declspec(dllimport) HMENU __stdcall GetMenu(HWND hwnd);
__declspec(dllimport) BOOL __stdcall SetMenu(HWND hwnd, HMENU menu);
__declspec(dllimport) BOOL __stdcall DrawMenuBar(HWND hwnd);
__declspec(dllimport) HMENU __stdcall GetSubMenu(HMENU menu, int pos);
__declspec(dllimport) int __stdcall GetMenuItemCount(HMENU menu);
__declspec(dllimport) UINT __stdcall GetMenuItemID(HMENU menu, int pos);
__declspec(dllimport) int __stdcall GetMenuStringA(HMENU menu, UINT item, char *buf, int max, UINT flags);
__declspec(dllimport) DWORD __stdcall CheckMenuItem(HMENU menu, UINT item, UINT flags);
__declspec(dllimport) DWORD __stdcall EnableMenuItem(HMENU menu, UINT item, UINT flags);
__declspec(dllimport) HMENU __stdcall LoadMenuA(HANDLE inst, const char *name);
__declspec(dllimport) int __stdcall GetWindowTextA(HWND hwnd, char *buf, int max);
__declspec(dllimport) const char *__stdcall GetCommandLineA(void);
__declspec(dllimport) HWND __stdcall FindWindowA(const char *cls, const char *name);
__declspec(dllimport) uint64_t __stdcall SetTimer(HWND hwnd, uint64_t id, UINT ms, void (__stdcall *proc)(HWND, UINT, uint64_t, DWORD));
__declspec(dllimport) BOOL __stdcall KillTimer(HWND hwnd, uint64_t id);

#define WM_KEYDOWN 0x0100
#define WM_SYSCHAR 0x0106
#define WM_INITDIALOG 0x0110
#define WM_COMMAND 0x0111
#define VK_TAB 0x09
#define VK_LEFT 0x25
#define VK_UP 0x26
#define VK_RIGHT 0x27
#define VK_DOWN 0x28
#define MF_BYCOMMAND 0
#define MF_BYPOSITION 0x400
#define MF_CHECKED 8
#define MF_GRAYED 1
#define PM_REMOVE 1
#define TEMPLATE(n) ((const char *)(uintptr_t)(n))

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

static UINT commands[32];
static int command_count;
static int modal_mode;
static INT_PTR __stdcall dlgproc(HWND h, UINT m, WPARAM w, LPARAM l) {
    (void)l;
    if (m == WM_INITDIALOG) return 1;
    if (m == WM_COMMAND) {
        /* Menu items and button clicks only, not a control's other notifications (the
           edit control says when it gets or loses the focus). */
        if ((w >> 16) != 0) return 1;
        if (command_count < 32) commands[command_count++] = (UINT)(w & 0xFFFF);
        if (modal_mode && (w & 0xFFFF) == 202) EndDialog(h, 202);
        return 1;
    }
    return 0;
}
static int hosted(void) {
    const char *c = GetCommandLineA();
    for (; *c; c++)
        if (c[0] == 'h' && c[1] == 'o' && c[2] == 's' && c[3] == 't') return 1;
    return 0;
}
static void __stdcall choose_exit(HWND h, UINT m, uint64_t id, DWORD t) {
    (void)h; (void)m; (void)t;
    KillTimer(0, id);
    HWND box = FindWindowA("#32770", "Menu dialog");
    if (box) PostMessageA(box, WM_COMMAND, 202, 0);
}
static int last_command(void) { return command_count ? (int)commands[command_count - 1] : 0; }
static void pump(void) {
    MSG msg;
    while (PeekMessageA(&msg, 0, 0, 0, PM_REMOVE)) DispatchMessageA(&msg);
}
static int key(HWND dlg, HWND target, WPARAM vk) {
    MSG msg = {target, WM_KEYDOWN, vk, 0, 0, {0, 0}};
    return IsDialogMessageA(dlg, &msg);
}
static int alt(HWND dlg, HWND target, char c) {
    MSG msg = {target, WM_SYSCHAR, (WPARAM)(unsigned char)c, 0, 0, {0, 0}};
    return IsDialogMessageA(dlg, &msg);
}
static int text_is(HMENU menu, UINT item, UINT flags, const char *want) {
    char buf[64];
    int n = GetMenuStringA(menu, item, buf, sizeof buf, flags);
    int i = 0;
    while (want[i] && buf[i] == want[i]) i++;
    return want[i] == 0 && buf[i] == 0 && n == i;
}

unsigned entry(void) {
    /* ---- a menu on a dialog ---- */
    HWND dlg = CreateDialogParamA(0, TEMPLATE(800), 0, dlgproc, 0);
    CHECK(dlg);
    HMENU bar = GetMenu(dlg);
    CHECK(bar && GetMenuItemCount(bar) == 2);
    HMENU file = GetSubMenu(bar, 0), help = GetSubMenu(bar, 1);
    CHECK(file && help && GetMenuItemCount(file) == 2 && GetMenuItemCount(help) == 1);
    CHECK(GetMenuItemID(file, 0) == 201 && GetMenuItemID(file, 1) == 202 && GetMenuItemID(help, 0) == 203);
    CHECK(text_is(bar, 0, MF_BYPOSITION, "&File") && text_is(file, 202, MF_BYCOMMAND, "E&xit"));
    /* The template's size is the client area; the bar is on top of that. */
    RECT client, outer;
    CHECK(GetClientRect(dlg, &client) && client.right == 240 && client.bottom == 140);
    CHECK(GetWindowRect(dlg, &outer) && outer.right - outer.left == 240 + 6 && outer.bottom - outer.top == 140 + 23 + 6 + 19);
    /* A command from the menu is the dialog procedure's to answer. */
    SendMessageA(dlg, WM_COMMAND, 203, 0);
    CHECK(last_command() == 203);
    PostMessageA(dlg, WM_COMMAND, 201, 0);
    pump();
    CHECK(last_command() == 201);
    /* The menu is the program's to change, as any menu is. */
    CHECK(CheckMenuItem(file, 201, MF_CHECKED) == 0 && (CheckMenuItem(file, 201, 0) & MF_CHECKED));
    CHECK(EnableMenuItem(help, 203, MF_GRAYED) == 0);
    EnableMenuItem(help, 203, 0);
    /* Without the bar the window is as it was and its client area is taller. */
    CHECK(SetMenu(dlg, 0) && GetMenu(dlg) == 0);
    CHECK(GetClientRect(dlg, &client) && client.bottom == 140 + 19);
    CHECK(GetWindowRect(dlg, &outer) && outer.bottom - outer.top == 140 + 23 + 6 + 19);
    CHECK(SetMenu(dlg, bar) && GetMenu(dlg) == bar && DrawMenuBar(dlg));
    CHECK(GetClientRect(dlg, &client) && client.bottom == 140);

    /* ---- arrow keys go round a group ---- */
    HWND name = GetDlgItem(dlg, 502), one = GetDlgItem(dlg, 601), two = GetDlgItem(dlg, 602), three = GetDlgItem(dlg, 603);
    HWND loud = GetDlgItem(dlg, 604), go = GetDlgItem(dlg, 1), cancel = GetDlgItem(dlg, 2);
    CHECK(name && one && two && three && loud && go && cancel);
    SetFocus(one);
    CHECK(key(dlg, one, VK_DOWN) && GetFocus() == two && IsDlgButtonChecked(dlg, 602) == 1 && IsDlgButtonChecked(dlg, 601) == 0);
    CHECK(key(dlg, two, VK_RIGHT) && GetFocus() == three && IsDlgButtonChecked(dlg, 603) == 1 && IsDlgButtonChecked(dlg, 602) == 0);
    CHECK(key(dlg, three, VK_DOWN) && GetFocus() == one && IsDlgButtonChecked(dlg, 601) == 1); /* wraps */
    CHECK(key(dlg, one, VK_UP) && GetFocus() == three && IsDlgButtonChecked(dlg, 603) == 1);
    CHECK(key(dlg, three, VK_LEFT) && GetFocus() == two);
    /* The group ends where the next group starts: the check box is its own. */
    HWND fast = GetDlgItem(dlg, 605);
    CHECK(key(dlg, loud, VK_DOWN) && GetFocus() == fast); /* the controls after it are in its group */
    CHECK(key(dlg, fast, VK_DOWN) && GetFocus() == go);
    CHECK(IsDlgButtonChecked(dlg, 604) == 0 && IsDlgButtonChecked(dlg, 605) == 0); /* moving to a check box's group-mates checks nothing */
    /* A control that asks for the arrows keeps them. */
    SetFocus(name);
    CHECK(!key(dlg, name, VK_DOWN) && GetFocus() == name);
    /* The radio button that was chosen is the one Tab stops at. */
    SetFocus(name);
    CHECK(key(dlg, name, VK_TAB) && GetFocus() == GetDlgItem(dlg, 602));
    SendMessageA(one, 0xF5, 0, 0); /* BM_CLICK */
    SetFocus(name);
    CHECK(key(dlg, name, VK_TAB) && GetFocus() == one);

    /* ---- mnemonics ---- */
    command_count = 0;
    CHECK(alt(dlg, GetFocus(), 't') && GetFocus() == two && IsDlgButtonChecked(dlg, 602) == 1); /* &Two: chosen */
    CHECK(alt(dlg, GetFocus(), 'E') && GetFocus() == three && IsDlgButtonChecked(dlg, 603) == 1); /* Thre&e, in either case */
    CHECK(alt(dlg, GetFocus(), 'l') && IsDlgButtonChecked(dlg, 604) == 1 && GetFocus() == loud); /* &Loud: toggled */
    CHECK(alt(dlg, GetFocus(), 'l') && IsDlgButtonChecked(dlg, 604) == 0);
    CHECK(alt(dlg, GetFocus(), 'n') && GetFocus() == name); /* &Name: a label passes the focus to what follows it */
    CHECK(alt(dlg, GetFocus(), 'g') && last_command() == 1); /* &Go: pressed */
    CHECK(!alt(dlg, GetFocus(), 'q')); /* no control has it: left for the menu */
    CHECK(!alt(dlg, GetFocus(), 'h')); /* the menu's &Help: no control has it either */
    /* &Fast is a control's mnemonic and also the letter of the menu's &File: the dialog's loop
       sees the key first, so the control wins. */
    CHECK(alt(dlg, GetFocus(), 'f') && IsDlgButtonChecked(dlg, 605) == 1 && GetFocus() == GetDlgItem(dlg, 605));

    /* ---- a modal dialog with a menu, ended by its Exit item ---- */
    CHECK(DestroyWindow(dlg) && !IsWindow(dlg));
    command_count = 0;
    modal_mode = 1;
    /* Run on its own, a timer posts what choosing Exit would; run with "host" on the
       command line, the harness chooses it with the real menu (File, then Exit). */
    if (!hosted()) SetTimer(0, 0, 5, choose_exit);
    INT_PTR result = DialogBoxParamA(0, TEMPLATE(801), 0, dlgproc, 0);
    CHECK(result == 202 && last_command() == 202);
    if (hosted()) {
        /* What the harness did before choosing Exit: Alt+G (the Go button), a click on
           "One", the Down arrow (which chooses "Two"), Alt+L (the Loud check box), and Alt+F,
           which is the Fast check box's mnemonic and the menu's &File: the control wins. (Alt+H,
           which only the menu has, opened Help, and said nothing to the dialog.) */
        CHECK(command_count == 6 && commands[0] == 1 && commands[1] == 601 && commands[2] == 602 && commands[3] == 604 && commands[4] == 605);
    }
    ExitProcess(first_failed);
    return 0xFFFF;
}
