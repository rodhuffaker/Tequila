/* PE32 (32-bit) fixture for tequila-loader32's GetModuleFileNameW
 * (KERNEL32.dll) binding.
 *
 * Checks: hModule == NULL resumes this loader's own documented
 * placeholder path ("C:\a.exe", a real fully-qualified Windows path
 * shape, not a bare filename - see the binding's own doc), NUL-
 * terminated, with the real string length (not counting the NUL)
 * returned; a buffer too small to hold it is truncated to exactly
 * nSize wide characters, still NUL-terminated within that count, with
 * nSize itself (not the real needed length) returned - the real,
 * current (Vista+) Windows contract, confirmed against Wine; a handle
 * this loader never handed out at all resumes 0. Returns 0xDEAD000N
 * naming exactly which step failed, or 0x600DF00D on full success. */

typedef unsigned short wchar_t_;

__declspec(dllimport) unsigned __stdcall GetModuleFileNameW(
    void *, wchar_t_ *, unsigned);

static int wide_eq(const wchar_t_ *w, const char *narrow) {
    while (*narrow) {
        if (*w != (wchar_t_)(unsigned char)*narrow) {
            return 0;
        }
        w++;
        narrow++;
    }
    return *w == 0;
}

unsigned entry(void) {
    wchar_t_ buf[32];
    for (unsigned i = 0; i < 32; i++) {
        buf[i] = 0xDEAD;
    }

    unsigned len = GetModuleFileNameW((void *)0, buf, 32);
    if (len != 8) {
        return 0xDEAD0001; /* "C:\a.exe" is 8 real wide characters. */
    }
    if (!wide_eq(buf, "C:\\a.exe")) {
        return 0xDEAD0002;
    }

    /* Too small to hold "C:\a.exe\0" (9 units): must truncate to
     * exactly 4 units, still NUL-terminated within them, and return 4
     * itself - not the real needed length. */
    for (unsigned i = 0; i < 32; i++) {
        buf[i] = 0xDEAD;
    }
    len = GetModuleFileNameW((void *)0, buf, 4);
    if (len != 4) {
        return 0xDEAD0003;
    }
    if (buf[3] != 0) {
        return 0xDEAD0004; /* still NUL-terminated within the truncated count. */
    }
    if (!wide_eq(buf, "C:\\")) {
        return 0xDEAD0005; /* the first 3 real characters, verbatim. */
    }

    /* A handle this loader never handed out at all. */
    len = GetModuleFileNameW((void *)0xDEADBEEF, buf, 32);
    if (len != 0) {
        return 0xDEAD0006;
    }

    return 0x600DF00D;
}
