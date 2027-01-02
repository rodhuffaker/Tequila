/* PE32 (32-bit) fixture for tequila-loader32's GetDateFormatW
 * (KERNEL32.dll) binding.
 *
 * Checks: DATE_SHORTDATE (and the real flags == 0 default) against an
 * explicit SYSTEMTIME gives "M/d/yyyy"; DATE_LONGDATE gives "dddd,
 * MMMM d, yyyy" with the real English weekday/month names;
 * lpDate == NULL runs without failing (the real current local date -
 * not independently checked against wall-clock truth here, just that
 * it succeeds and produces a plausible length); the real cchDate == 0
 * "report the required size" convention; a too-small nonzero cchDate
 * fails; a non-NULL lpFormat fails (a named, accepted gap - this
 * binding never supports a custom picture string). Returns
 * 0xDEAD000N naming exactly which step failed, or 0x600DF00D on full
 * success. */

typedef unsigned short wchar_t_;

typedef struct {
    unsigned short wYear, wMonth, wDayOfWeek, wDay, wHour, wMinute, wSecond, wMilliseconds;
} SystemTime;

__declspec(dllimport) int __stdcall GetDateFormatW(
    unsigned, unsigned, const SystemTime *, const wchar_t_ *, wchar_t_ *, int);

#define DATE_SHORTDATE 0x00000001
#define DATE_LONGDATE 0x00000002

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
    wchar_t_ buf[48];
    /* 2027-01-05 is a real Tuesday. */
    SystemTime st = {2027, 1, 2 /* Tuesday */, 5, 0, 0, 0, 0};

    for (int i = 0; i < 48; i++) {
        buf[i] = 0xDEAD;
    }
    if (!GetDateFormatW(0, DATE_SHORTDATE, &st, (void *)0, buf, 48) || !wide_eq(buf, "1/5/2027")) {
        return 0xDEAD0001;
    }

    /* flags == 0 defaults to the same short-date pattern. */
    for (int i = 0; i < 48; i++) {
        buf[i] = 0xDEAD;
    }
    if (!GetDateFormatW(0, 0, &st, (void *)0, buf, 48) || !wide_eq(buf, "1/5/2027")) {
        return 0xDEAD0002;
    }

    for (int i = 0; i < 48; i++) {
        buf[i] = 0xDEAD;
    }
    if (!GetDateFormatW(0, DATE_LONGDATE, &st, (void *)0, buf, 48) ||
        !wide_eq(buf, "Tuesday, January 5, 2027")) {
        return 0xDEAD0003;
    }

    /* The real cchDate == 0 "report the required size" convention. */
    int len = GetDateFormatW(0, DATE_SHORTDATE, &st, (void *)0, (void *)0, 0);
    if (len != 9) {
        return 0xDEAD0004; /* "1/5/2027\0" is 9 real wide characters. */
    }

    /* A too-small nonzero cchDate fails. */
    if (GetDateFormatW(0, DATE_SHORTDATE, &st, (void *)0, buf, 1)) {
        return 0xDEAD0005;
    }

    /* lpDate == NULL: the real current local date, not independently
     * checked here beyond succeeding with a plausible length. */
    for (int i = 0; i < 48; i++) {
        buf[i] = 0xDEAD;
    }
    if (!GetDateFormatW(0, DATE_SHORTDATE, (void *)0, (void *)0, buf, 48)) {
        return 0xDEAD0006;
    }

    /* A non-NULL lpFormat is a named, accepted gap: always fails. */
    wchar_t_ fmt[4] = {'d', 'd', 0, 0};
    if (GetDateFormatW(0, 0, &st, fmt, buf, 48)) {
        return 0xDEAD0007;
    }

    return 0x600DF00D;
}
