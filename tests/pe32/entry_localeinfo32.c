/* PE32 (32-bit) fixture for tequila-loader32's GetLocaleInfoW
 * (KERNEL32.dll) binding.
 *
 * Checks: LOCALE_USER_DEFAULT with a handful of real, well-known
 * en-US LCTYPE values (decimal separator, short date pattern, ISO
 * country code); the real cchData == 0 "report the required size"
 * convention; a too-small nonzero cchData fails; an LCTYPE outside
 * this binding's own fixed table fails; LOCALE_RETURN_NUMBER fails
 * (a named, accepted gap - see the binding's own doc); a locale other
 * than the one real LCID this loader ever reports fails. Returns
 * 0xDEAD000N naming exactly which step failed, or 0x600DF00D on full
 * success. */

typedef unsigned short wchar_t_;

__declspec(dllimport) int __stdcall GetLocaleInfoW(unsigned, unsigned, wchar_t_ *, int);

#define LOCALE_USER_DEFAULT 0x0400
#define LOCALE_SDECIMAL 0x000E
#define LOCALE_SSHORTDATE 0x001F
#define LOCALE_SISO3166CTRYNAME 0x005A
#define LOCALE_RETURN_NUMBER 0x20000000
#define LOCALE_ICOUNTRY 0x0005 /* a real LCTYPE, just not in this binding's table. */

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

    /* LOCALE_SDECIMAL: real required size is 2 ('.' + NUL). */
    int len = GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, (void *)0, 0);
    if (len != 2) {
        return 0xDEAD0001;
    }
    for (int i = 0; i < 32; i++) {
        buf[i] = 0xDEAD;
    }
    len = GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, buf, 32);
    if (len != 2 || !wide_eq(buf, ".")) {
        return 0xDEAD0002;
    }

    /* A too-small nonzero cchData fails. */
    if (GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, buf, 1)) {
        return 0xDEAD0003;
    }

    for (int i = 0; i < 32; i++) {
        buf[i] = 0xDEAD;
    }
    if (!GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SSHORTDATE, buf, 32) ||
        !wide_eq(buf, "M/d/yyyy")) {
        return 0xDEAD0004;
    }

    for (int i = 0; i < 32; i++) {
        buf[i] = 0xDEAD;
    }
    if (!GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SISO3166CTRYNAME, buf, 32) ||
        !wide_eq(buf, "US")) {
        return 0xDEAD0005;
    }

    /* An LCTYPE outside this binding's own fixed table fails. */
    if (GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_ICOUNTRY, buf, 32)) {
        return 0xDEAD0006;
    }

    /* LOCALE_RETURN_NUMBER is a named, accepted gap: always fails. */
    if (GetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL | LOCALE_RETURN_NUMBER, buf, 32)) {
        return 0xDEAD0007;
    }

    /* A locale other than the one real LCID this loader ever reports. */
    if (GetLocaleInfoW(0x040C /* French */, LOCALE_SDECIMAL, buf, 32)) {
        return 0xDEAD0008;
    }

    return 0x600DF00D;
}
