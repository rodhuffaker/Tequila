/* PE32 (32-bit) fixture for tequila-loader32's CompareStringW
 * (KERNEL32.dll) binding.
 *
 * Checks: equal strings compare equal; ordinal-shaped ordering between
 * two different strings, case-sensitively; a shorter string that is a
 * prefix of a longer one sorts first; NORM_IGNORECASE folds real ASCII
 * letters but leaves a non-letter difference intact; an explicit length
 * compares only that many units even when the buffer holds more after
 * it; a negative length measures a real NUL-terminated string. Mirrors
 * entry_comparestring32.c's own checks, CompareStringW's own signature
 * (a leading LCID/flags pair, and flags carrying NORM_IGNORECASE
 * instead of a separate trailing bool) - not a copy for its own sake.
 * Returns 0xDEAD000N naming exactly which step failed, or 0x600DF00D on
 * full success. */

typedef unsigned short wchar_t_;

__declspec(dllimport) int __stdcall CompareStringW(
    unsigned, unsigned, const wchar_t_ *, int, const wchar_t_ *, int);

#define LOCALE_USER_DEFAULT 0x0400
#define NORM_IGNORECASE 0x00000001
#define CSTR_LESS_THAN 1
#define CSTR_EQUAL 2
#define CSTR_GREATER_THAN 3

static void widen(const char *narrow, wchar_t_ *wide) {
    do {
        *wide++ = (wchar_t_)(unsigned char)*narrow;
    } while (*narrow++);
}

unsigned entry(void) {
    wchar_t_ abc[8];
    widen("abc", abc);
    wchar_t_ abd[8];
    widen("abd", abd);
    wchar_t_ ab[8];
    widen("ab", ab);
    wchar_t_ ABC[8];
    widen("ABC", ABC);
    wchar_t_ abc_bang[8];
    widen("abc!", abc_bang);

    if (CompareStringW(LOCALE_USER_DEFAULT, 0, abc, -1, abc, -1) != CSTR_EQUAL) {
        return 0xDEAD0001;
    }
    if (CompareStringW(LOCALE_USER_DEFAULT, 0, abc, -1, abd, -1) != CSTR_LESS_THAN) {
        return 0xDEAD0002; /* 'c' < 'd'. */
    }
    if (CompareStringW(LOCALE_USER_DEFAULT, 0, abd, -1, abc, -1) != CSTR_GREATER_THAN) {
        return 0xDEAD0003;
    }
    if (CompareStringW(LOCALE_USER_DEFAULT, 0, ab, -1, abc, -1) != CSTR_LESS_THAN) {
        return 0xDEAD0004; /* a common prefix: the shorter string sorts first. */
    }

    if (CompareStringW(LOCALE_USER_DEFAULT, 0, abc, -1, ABC, -1) != CSTR_GREATER_THAN) {
        return 0xDEAD0005; /* case-sensitive: lowercase sorts after uppercase. */
    }
    if (CompareStringW(LOCALE_USER_DEFAULT, NORM_IGNORECASE, abc, -1, ABC, -1) != CSTR_EQUAL) {
        return 0xDEAD0006; /* NORM_IGNORECASE: real ASCII folding. */
    }
    if (CompareStringW(LOCALE_USER_DEFAULT, NORM_IGNORECASE, abc_bang, -1, ABC, -1) == CSTR_EQUAL) {
        return 0xDEAD0007; /* a genuine non-letter difference must survive folding. */
    }

    /* An explicit length of 3 must ignore the trailing '!' entirely. */
    if (CompareStringW(LOCALE_USER_DEFAULT, 0, abc_bang, 3, abc, 3) != CSTR_EQUAL) {
        return 0xDEAD0008;
    }
    if (CompareStringW(LOCALE_USER_DEFAULT, 0, abc_bang, 4, abc, 3) != CSTR_GREATER_THAN) {
        return 0xDEAD0009; /* the real, explicit length 4 does include the '!'. */
    }

    return 0x600DF00D;
}
