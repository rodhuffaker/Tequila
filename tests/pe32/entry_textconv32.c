/* PE32 (32-bit) fixture for tequila-loader32's MultiByteToWideChar/
 * WideCharToMultiByte bindings - the real installer's own single most
 * load-bearing import pair among everything this loader had not yet
 * bound (confirmed from a fresh objdump -p of the real
 * RootsMagic-12-Setup.exe installer's own import table). Covers: a
 * real multi-byte UTF-8 sequence (the two-byte encoding of U+00E9,
 * e-acute) converted to UTF-16 including its trailing NUL
 * (cbMultiByte == -1); a required-size query (destination NULL); an
 * explicit byte count under CP_ACP, each byte mapped straight to its
 * own code point; a full UTF-8 round trip back through
 * WideCharToMultiByte; a too-small destination buffer, which must
 * fail with 0 rather than truncate; a code point above 0xFF, which
 * cannot survive a non-UTF8 target code page and must come back as a
 * real '?' substitution with lpUsedDefaultChar reporting it; CP_UTF8's
 * own real refusal of lpDefaultChar/lpUsedDefaultChar; and an
 * unsupported code page, which must be refused outright. Returns one
 * of several distinct 0xDEAD000N sentinels naming exactly which step
 * failed, or 0x600DF00D if every step succeeded. */

typedef unsigned short wchar_t_;

#define CP_ACP 0
#define CP_UTF8 65001

__declspec(dllimport) unsigned __stdcall MultiByteToWideChar(
    unsigned, unsigned, const char *, int, wchar_t_ *, int);
__declspec(dllimport) unsigned __stdcall WideCharToMultiByte(
    unsigned, unsigned, const wchar_t_ *, int, char *, int, const char *, int *);

static int wide_eq(const wchar_t_ *got, const wchar_t_ *want, int n) {
    for (int i = 0; i < n; i++) {
        if (got[i] != want[i]) {
            return 0;
        }
    }
    return 1;
}

static int bytes_eq(const char *got, const char *want, int n) {
    for (int i = 0; i < n; i++) {
        if (got[i] != want[i]) {
            return 0;
        }
    }
    return 1;
}

unsigned entry(void) {
    static const char utf8_src[] = "caf\xc3\xa9"; /* "café", UTF-8 */
    wchar_t_ wide[8] = {0, 0, 0, 0, 0, 0, 0, 0};

    unsigned wide_len = MultiByteToWideChar(CP_UTF8, 0, utf8_src, -1, wide, 8);
    if (wide_len != 5) { /* c a f e-acute NUL */
        return 0xDEAD0001;
    }
    static const wchar_t_ expect_wide[] = {'c', 'a', 'f', 0x00e9, 0};
    if (!wide_eq(wide, expect_wide, 5)) {
        return 0xDEAD0002;
    }

    unsigned needed = MultiByteToWideChar(CP_UTF8, 0, utf8_src, -1, 0, 0);
    if (needed != 5) {
        return 0xDEAD0003;
    }

    static const char acp_src[2] = {(char)0x41, (char)0xe9}; /* 'A', Latin-1 e-acute */
    wchar_t_ acp_wide[4] = {0, 0, 0, 0};
    unsigned acp_len = MultiByteToWideChar(CP_ACP, 0, acp_src, 2, acp_wide, 4);
    if (acp_len != 2 || acp_wide[0] != 0x41 || acp_wide[1] != 0xe9) {
        return 0xDEAD0004;
    }

    char mb[8] = {0};
    unsigned mb_len = WideCharToMultiByte(CP_UTF8, 0, wide, -1, mb, 8, 0, 0);
    if (mb_len != sizeof(utf8_src)) {
        return 0xDEAD0005;
    }
    if (!bytes_eq(mb, utf8_src, (int)mb_len)) {
        return 0xDEAD0006;
    }

    char tiny[2];
    if (WideCharToMultiByte(CP_UTF8, 0, wide, -1, tiny, 2, 0, 0) != 0) {
        return 0xDEAD0007;
    }

    static const wchar_t_ euro[] = {0x20ac, 0}; /* EURO SIGN, above 0xFF */
    char subst[4] = {0};
    int used_default = 0;
    unsigned subst_len = WideCharToMultiByte(CP_ACP, 0, euro, -1, subst, 4, 0, &used_default);
    if (subst_len != 2 || subst[0] != '?' || !used_default) {
        return 0xDEAD0008;
    }

    int bogus_used = 0;
    if (WideCharToMultiByte(CP_UTF8, 0, wide, -1, mb, 8, 0, &bogus_used) != 0) {
        return 0xDEAD0009;
    }

    if (MultiByteToWideChar(9999, 0, utf8_src, -1, wide, 8) != 0) {
        return 0xDEAD000A;
    }

    return 0x600DF00D;
}
