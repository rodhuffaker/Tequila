/* PE32 (32-bit) fixture for tequila-loader32's character-utility
 * cluster: USER32.dll's CharNextW/CharUpperW/CharUpperBuffW/
 * CharLowerBuffW and KERNEL32.dll's LCMapStringW.
 *
 * Checks: CharNextW advances by one real code unit, and never past
 * a real NUL terminator; CharUpperBuffW/CharLowerBuffW fold real
 * ASCII letters in place over an exact length, leaving a non-letter
 * byte untouched, and return that same length; CharUpperW's real
 * dual-mode contract - a real string pointer is folded in place and
 * the same pointer is returned, while a value whose high 16 bits
 * are zero is treated as a single WCHAR and its uppercase *value*
 * is returned, not a pointer; LCMapStringW's LCMAP_UPPERCASE/
 * LCMAP_LOWERCASE real buffer-size-query convention (including a
 * negative length's own real NUL-inclusive count), and a genuine
 * failure for an unsupported flag. Returns 0xDEAD000N naming
 * exactly which step failed, or 0x600DF00D on full success. */

typedef unsigned long DWORD;
typedef unsigned short wchar_t_;

__declspec(dllimport) wchar_t_ *__stdcall CharNextW(const wchar_t_ *);
__declspec(dllimport) wchar_t_ *__stdcall CharUpperW(wchar_t_ *);
__declspec(dllimport) DWORD __stdcall CharUpperBuffW(wchar_t_ *, DWORD);
__declspec(dllimport) DWORD __stdcall CharLowerBuffW(wchar_t_ *, DWORD);
__declspec(dllimport) int __stdcall LCMapStringW(
    DWORD, DWORD, const wchar_t_ *, int, wchar_t_ *, int);

#define LCMAP_LOWERCASE 0x00000100
#define LCMAP_UPPERCASE 0x00000200
#define LCMAP_SORTKEY 0x00000400

static void widen(const char *narrow, wchar_t_ *wide) {
    do {
        *wide++ = (wchar_t_)(unsigned char)*narrow;
    } while (*narrow++);
}

static int wide_eq(const wchar_t_ *a, const wchar_t_ *b) {
    while (*a && *a == *b) {
        a++;
        b++;
    }
    return *a == *b;
}

unsigned entry(void) {
    wchar_t_ hi[4];
    widen("hi", hi);

    wchar_t_ *p = CharNextW(hi);
    if (p != hi + 1 || *p != 'i') {
        return 0xDEAD0001;
    }
    p = CharNextW(p);
    if (p != hi + 2 || *p != 0) {
        return 0xDEAD0002;
    }
    wchar_t_ *past_end = CharNextW(p);
    if (past_end != p) {
        return 0xDEAD0003; /* must never advance past a real NUL terminator. */
    }

    wchar_t_ mixed[8];
    widen("aB3!c", mixed);
    if (CharUpperBuffW(mixed, 5) != 5) {
        return 0xDEAD0004;
    }
    wchar_t_ expected_upper[8];
    widen("AB3!C", expected_upper);
    if (!wide_eq(mixed, expected_upper)) {
        return 0xDEAD0005;
    }

    widen("aB3!c", mixed);
    if (CharLowerBuffW(mixed, 5) != 5) {
        return 0xDEAD0006;
    }
    wchar_t_ expected_lower[8];
    widen("ab3!c", expected_lower);
    if (!wide_eq(mixed, expected_lower)) {
        return 0xDEAD0007;
    }

    wchar_t_ hello[8];
    widen("hello", hello);
    wchar_t_ *ret = CharUpperW(hello);
    if (ret != hello) {
        return 0xDEAD0008; /* a real string: the same pointer comes back. */
    }
    wchar_t_ expected_hello[8];
    widen("HELLO", expected_hello);
    if (!wide_eq(hello, expected_hello)) {
        return 0xDEAD0009;
    }

    /* High 16 bits zero: a single WCHAR by value, not a pointer. */
    wchar_t_ *single = CharUpperW((wchar_t_ *)(unsigned long)'q');
    if ((unsigned long)single != 'Q') {
        return 0xDEAD000A;
    }

    wchar_t_ src[8];
    widen("MiXeD", src);
    int needed = LCMapStringW(0, LCMAP_LOWERCASE, src, -1, 0, 0);
    if (needed != 6) {
        return 0xDEAD000B; /* a negative length's own real NUL-inclusive count. */
    }
    wchar_t_ dst[8];
    int written = LCMapStringW(0, LCMAP_LOWERCASE, src, -1, dst, 8);
    if (written != 6) {
        return 0xDEAD000C;
    }
    wchar_t_ expected_mixed_lower[8];
    widen("mixed", expected_mixed_lower);
    if (!wide_eq(dst, expected_mixed_lower)) {
        return 0xDEAD000D;
    }

    int too_small = LCMapStringW(0, LCMAP_LOWERCASE, src, -1, dst, 2);
    if (too_small != 0) {
        return 0xDEAD000E;
    }

    if (LCMapStringW(0, LCMAP_SORTKEY, src, -1, dst, 8)) {
        return 0xDEAD000F; /* an unsupported flag must genuinely fail. */
    }

    return 0x600DF00D;
}
