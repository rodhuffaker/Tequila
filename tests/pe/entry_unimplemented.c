/*
 * Calls an import Tequila is nowhere near implementing (taskbar flashing), so
 * tests of "an unimplemented import stops the guest and names it" keep
 * meaning that as the set of implemented behaviors grows.
 */
__declspec(dllimport) int __stdcall FlashWindow(void *hwnd, int invert);

unsigned entry(void) {
    return (unsigned)FlashWindow(0, 1);
}
