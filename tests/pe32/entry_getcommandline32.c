/* PE32 (32-bit) fixture for tequila-loader32's GetCommandLineA/
 * GetCommandLineW binding - a fixed, openly synthetic placeholder
 * ("a.exe", no arguments), since this loader has no real launching
 * parent or argv to report at all (see bind_standard_process_info's
 * own doc). Checks: both report the same five real characters, NUL-
 * terminated, and both calls return the exact same pointer each time
 * (one real backing page per Imports table, not a fresh allocation
 * per call). Returns one of several distinct sentinels naming
 * exactly which step failed, or 0x600DF00D if every step succeeded. */

__declspec(dllimport) char *__stdcall GetCommandLineA(void);
__declspec(dllimport) unsigned short *__stdcall GetCommandLineW(void);

unsigned entry(void) {
    char *a = GetCommandLineA();
    if (!a) return 0xDEAD0001;
    if (a[0] != 'a' || a[1] != '.' || a[2] != 'e' || a[3] != 'x' || a[4] != 'e')
        return 0xDEAD0002;
    if (a[5] != '\0') return 0xDEAD0004;
    if (GetCommandLineA() != a) return 0xDEAD0005;

    unsigned short *w = GetCommandLineW();
    if (!w) return 0xDEAD0006;
    if (w[0] != L'a' || w[1] != L'.' || w[2] != L'e' || w[3] != L'x' || w[4] != L'e')
        return 0xDEAD0007;
    if (w[5] != 0) return 0xDEAD0008;
    if (GetCommandLineW() != w) return 0xDEAD0009;

    return 0x600DF00D;
}
