/*
 * Calls an import Tequila is nowhere near implementing (a GUI function), so
 * tests of "an unimplemented import stops the guest and names it" keep
 * meaning that as the set of implemented behaviors grows.
 */
__declspec(dllimport) int __stdcall MessageBoxA(void *hwnd, const char *text, const char *caption, unsigned type);

unsigned entry(void) {
    return (unsigned)MessageBoxA(0, "hello", "tequila", 0);
}
