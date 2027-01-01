/* PE32 (32-bit) fixture for tequila-loader32's InitCommonControls
 * binding, COMCTL32.dll's first and only bound import so far - a
 * real void function with no parameters, here just confirming the
 * import resolves and the call returns control to the guest at all
 * (there is nothing else observable to check: real Windows itself
 * gives this function no return value either). */

__declspec(dllimport) void __stdcall InitCommonControls(void);

unsigned entry(void) {
    InitCommonControls();
    return 0x600DF00D;
}
