/* PE32 (32-bit) fixture for tequila-loader32's real USER32.dll window/
 * message-surface binding (`Imports::bind_standard_windows`): registers
 * a real window class with a real guest window procedure, creates a
 * real window from it, and exercises every real guest-callback path
 * that binding adds - CreateWindowExW's real WM_NCCREATE/WM_CREATE
 * sequence, DispatchMessageW, CallWindowProcW and DestroyWindow's real
 * WM_DESTROY - plus a few of the simpler, non-callback functions
 * (SetWindowLongW, GetSystemMetrics, MessageBoxW, ExitWindowsEx,
 * PostQuitMessage/PeekMessageW's own real WM_QUIT delivery).
 *
 * Uses real <windows.h> structs throughout (WNDCLASSEXW, MSG), not
 * hand-rolled byte layouts, so a real layout mismatch in the binding
 * itself - not just in this fixture's own guess at one - is what a
 * failure here would mean. */

#include <windows.h>

#define WM_USER_TEST 0x0400
#define CREATE_PARAM ((void *)0x11112222)

static volatile unsigned nccreate_seen = 0;
static volatile unsigned create_seen = 0;
static volatile unsigned destroy_seen = 0;
static volatile unsigned custom_wparam = 0;
static volatile unsigned userdata_before_destroy = 0;

static LRESULT CALLBACK wndproc(HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam) {
    (void)hwnd;
    switch (msg) {
    case WM_NCCREATE: {
        CREATESTRUCTW *cs = (CREATESTRUCTW *)lparam;
        if (cs->lpCreateParams == CREATE_PARAM) {
            nccreate_seen = 1;
        }
        return 1; /* accept */
    }
    case WM_CREATE: {
        CREATESTRUCTW *cs = (CREATESTRUCTW *)lparam;
        if (cs->lpCreateParams == CREATE_PARAM) {
            create_seen = 1;
        }
        return 0; /* accept */
    }
    case WM_DESTROY:
        destroy_seen = 1;
        return 0;
    case WM_USER_TEST:
        custom_wparam = (unsigned)wparam;
        return 0xABCD1234;
    default:
        return 0;
    }
}

unsigned entry(void) {
    WNDCLASSEXW wc;
    wc.cbSize = sizeof(wc);
    wc.style = 0;
    wc.lpfnWndProc = wndproc;
    wc.cbClsExtra = 0;
    wc.cbWndExtra = 0;
    wc.hInstance = 0;
    wc.hIcon = 0;
    wc.hCursor = 0;
    wc.hbrBackground = 0;
    wc.lpszMenuName = 0;
    wc.lpszClassName = L"TequilaTestClass";
    wc.hIconSm = 0;

    if (RegisterClassExW(&wc) == 0) {
        return 0xDEAD0001; /* RegisterClassExW itself failed */
    }

    HWND hwnd = CreateWindowExW(0, L"TequilaTestClass", L"Test Window", 0, 100, 100, 200, 200, 0, 0, 0,
                                 CREATE_PARAM);
    if (hwnd == 0) {
        return 0xDEAD0002; /* CreateWindowExW itself failed */
    }
    if (!nccreate_seen) {
        return 0xDEAD0003; /* WM_NCCREATE never reached the real wndproc with the real CREATESTRUCT */
    }
    if (!create_seen) {
        return 0xDEAD0004; /* WM_CREATE never reached the real wndproc with the real CREATESTRUCT */
    }

    /* SetWindowLongW: GWL_USERDATA round-trips through CallWindowProcW's
     * own wndproc call indirectly - here, just confirm the old value
     * comes back as 0 (never set before) and the window is still real
     * afterward via a second call reading it back through the same
     * SetWindowLongW (whose own return is always the *previous* value). */
    unsigned old = SetWindowLongW(hwnd, GWL_USERDATA, 0xCAFEF00D);
    if (old != 0) {
        return 0xDEAD0005; /* GWL_USERDATA's real previous value should start at 0 */
    }
    old = SetWindowLongW(hwnd, GWL_USERDATA, 0xCAFEF00D);
    if (old != 0xCAFEF00D) {
        return 0xDEAD0006; /* SetWindowLongW's own real "previous value" contract */
    }

    /* CallWindowProcW: call the real wndproc directly with a custom
     * message, independent of any real posted/dispatched message. */
    unsigned result = CallWindowProcW((WNDPROC)wndproc, hwnd, WM_USER_TEST, 0x5EED, 0);
    if (result != 0xABCD1234) {
        return 0xDEAD0007; /* CallWindowProcW's own real return-value relay */
    }
    if (custom_wparam != 0x5EED) {
        return 0xDEAD0008; /* CallWindowProcW's own real wParam relay */
    }

    /* DispatchMessageW: a real MSG, dispatched the same way a real
     * message loop's own DispatchMessageW call would. */
    MSG msg;
    msg.hwnd = hwnd;
    msg.message = WM_USER_TEST;
    msg.wParam = 0x1234;
    msg.lParam = 0;
    result = DispatchMessageW(&msg);
    if (result != 0xABCD1234) {
        return 0xDEAD0009; /* DispatchMessageW's own real return-value relay */
    }
    if (custom_wparam != 0x1234) {
        return 0xDEAD000A; /* DispatchMessageW's own real wParam relay */
    }

    /* GetSystemMetrics: real screen size this loader's own WindowSystem
     * defaults to. */
    if (GetSystemMetrics(SM_CXSCREEN) != 1024 || GetSystemMetrics(SM_CYSCREEN) != 768) {
        return 0xDEAD000B;
    }

    /* MessageBoxW: a real, fixed, headless default-button answer. */
    if (MessageBoxW(0, L"text", L"caption", MB_YESNO) != IDYES) {
        return 0xDEAD000C;
    }

    /* PostQuitMessage + PeekMessageW: a real WM_QUIT delivered back
     * through the real message queue. */
    PostQuitMessage(42);
    if (!PeekMessageW(&msg, 0, 0, 0, PM_REMOVE)) {
        return 0xDEAD000D; /* PeekMessageW found nothing after PostQuitMessage */
    }
    if (msg.message != WM_QUIT || (int)msg.wParam != 42) {
        return 0xDEAD000E; /* the real synthesized WM_QUIT message itself */
    }

    /* DestroyWindow: sends the real WM_DESTROY, then really removes the
     * window - a second SetWindowLongW on the same hwnd must now fail. */
    userdata_before_destroy = custom_wparam;
    if (!DestroyWindow(hwnd)) {
        return 0xDEAD000F;
    }
    if (!destroy_seen) {
        return 0xDEAD0010; /* WM_DESTROY never reached the real wndproc */
    }
    if (SetWindowLongW(hwnd, GWL_USERDATA, 0) != 0) {
        return 0xDEAD0011; /* the window should really be gone by now */
    }

    if (ExitWindowsEx(0, 0) != 1) {
        return 0xDEAD0012;
    }

    (void)userdata_before_destroy;
    return 0x600DF00D;
}
