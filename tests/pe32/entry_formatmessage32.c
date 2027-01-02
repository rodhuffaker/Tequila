/* PE32 (32-bit) fixture for tequila-loader32's FormatMessageW
 * (KERNEL32.dll) binding.
 *
 * Checks: a real system error code (ERROR_FILE_NOT_FOUND) into a
 * caller-supplied fixed buffer gives the real, exact message text,
 * and the real return value excludes the trailing NUL;
 * FORMAT_MESSAGE_ALLOCATE_BUFFER allocates a real buffer through
 * lpBuffer treated as an LPWSTR*, freed by the real LocalFree; a code
 * outside this binding's own table fails; a too-small nonzero buffer
 * fails; a language ID other than neutral/en-US fails; a flags value
 * without FORMAT_MESSAGE_FROM_SYSTEM fails (a named, accepted gap).
 * Returns 0xDEAD000N naming exactly which step failed, or 0x600DF00D
 * on full success. */

typedef unsigned short wchar_t_;

__declspec(dllimport) unsigned __stdcall FormatMessageW(
    unsigned, const void *, unsigned, unsigned, void *, unsigned, void *);
__declspec(dllimport) void *__stdcall LocalFree(void *);

#define FORMAT_MESSAGE_ALLOCATE_BUFFER 0x00000100
#define FORMAT_MESSAGE_FROM_SYSTEM 0x00001000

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
    wchar_t_ buf[64];
    for (unsigned i = 0; i < 64; i++) {
        buf[i] = 0xDEAD;
    }

    /* ERROR_FILE_NOT_FOUND (2) into a fixed buffer. */
    unsigned n = FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM, (void *)0, 2, 0, buf, 64, (void *)0);
    if (n != 44) {
        return 0xDEAD0001; /* real message length, excluding the NUL. */
    }
    if (!wide_eq(buf, "The system cannot find the file specified.\r\n")) {
        return 0xDEAD0002;
    }

    /* FORMAT_MESSAGE_ALLOCATE_BUFFER: lpBuffer is an LPWSTR*. */
    wchar_t_ *allocated = (wchar_t_ *)0xDEADBEEF;
    n = FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_ALLOCATE_BUFFER, (void *)0, 5, 0,
                        &allocated, 0, (void *)0);
    if (n != 19 || allocated == (wchar_t_ *)0xDEADBEEF || !allocated) {
        return 0xDEAD0003;
    }
    if (!wide_eq(allocated, "Access is denied.\r\n")) {
        return 0xDEAD0004;
    }
    if (LocalFree(allocated) != (void *)0) {
        return 0xDEAD0005;
    }

    /* A code outside this binding's own table fails. */
    if (FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM, (void *)0, 0xDEADBEEF, 0, buf, 64, (void *)0)) {
        return 0xDEAD0006;
    }

    /* A too-small nonzero buffer fails. */
    if (FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM, (void *)0, 2, 0, buf, 1, (void *)0)) {
        return 0xDEAD0007;
    }

    /* A language ID other than neutral/en-US fails. */
    if (FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM, (void *)0, 2, 0x040C, buf, 64, (void *)0)) {
        return 0xDEAD0008;
    }

    /* Without FORMAT_MESSAGE_FROM_SYSTEM: a named, accepted gap. */
    if (FormatMessageW(0, (void *)0, 2, 0, buf, 64, (void *)0)) {
        return 0xDEAD0009;
    }

    return 0x600DF00D;
}
