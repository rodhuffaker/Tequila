/* PE32 (32-bit) fixture for tequila-loader32's EnumCalendarInfoW
 * (KERNEL32.dll) binding - this loader's first real guest callback
 * invocation (native Rust code calling back into 32-bit guest code).
 *
 * Checks: the callback is really invoked, with a real, readable wide
 * string matching the requested CALTYPE (CAL_SSHORTDATE,
 * CAL_SDAYNAME1, CAL_SMONTHNAME1); the overall call returns TRUE
 * regardless of what the callback itself returned (both TRUE and
 * FALSE are exercised); an unsupported CALTYPE fails without ever
 * invoking the callback; an unsupported CALID (calendar) fails the
 * same way; and the guest's own local state (a counter, incremented
 * inside the callback) is observably correct afterward, proving the
 * callback really ran as ordinary guest code, not a native stand-in.
 * Returns 0xDEAD000N naming exactly which step failed, or 0x600DF00D
 * on full success. */

typedef unsigned short wchar_t_;

typedef int(__stdcall *CalInfoProc)(wchar_t_ *);

__declspec(dllimport) int __stdcall EnumCalendarInfoW(CalInfoProc, unsigned, unsigned, unsigned);

#define LOCALE_USER_DEFAULT 0x0400
#define CAL_GREGORIAN 1
#define CAL_ICALINTVALUE 0x01
#define CAL_SSHORTDATE 0x05
#define CAL_SDAYNAME1 0x07
#define CAL_SMONTHNAME1 0x15

static unsigned g_call_count;
static wchar_t_ g_last_string[64];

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

static int __stdcall returns_true_callback(wchar_t_ *s) {
    g_call_count++;
    unsigned i = 0;
    for (; s[i] && i < 63; i++) {
        g_last_string[i] = s[i];
    }
    g_last_string[i] = 0;
    return 1;
}

static int __stdcall returns_false_callback(wchar_t_ *s) {
    (void)s;
    g_call_count++;
    return 0;
}

unsigned entry(void) {
    g_call_count = 0;
    if (!EnumCalendarInfoW(returns_true_callback, LOCALE_USER_DEFAULT, CAL_GREGORIAN, CAL_SSHORTDATE)) {
        return 0xDEAD0001;
    }
    if (g_call_count != 1) {
        return 0xDEAD0002;
    }
    if (!wide_eq(g_last_string, "M/d/yyyy")) {
        return 0xDEAD0003;
    }

    g_call_count = 0;
    if (!EnumCalendarInfoW(returns_true_callback, LOCALE_USER_DEFAULT, CAL_GREGORIAN, CAL_SDAYNAME1)) {
        return 0xDEAD0004;
    }
    if (!wide_eq(g_last_string, "Monday")) {
        return 0xDEAD0005;
    }

    g_call_count = 0;
    if (!EnumCalendarInfoW(returns_true_callback, LOCALE_USER_DEFAULT, CAL_GREGORIAN, CAL_SMONTHNAME1)) {
        return 0xDEAD0006;
    }
    if (!wide_eq(g_last_string, "January")) {
        return 0xDEAD0007;
    }

    /* The overall call succeeds regardless of the callback's own
     * return value - with only one real item, nothing is left to stop
     * early. */
    g_call_count = 0;
    if (!EnumCalendarInfoW(returns_false_callback, LOCALE_USER_DEFAULT, CAL_GREGORIAN, CAL_ICALINTVALUE)) {
        return 0xDEAD0008;
    }
    if (g_call_count != 1) {
        return 0xDEAD0009;
    }

    /* An unsupported CALTYPE fails without ever invoking the callback. */
    g_call_count = 0;
    if (EnumCalendarInfoW(returns_true_callback, LOCALE_USER_DEFAULT, CAL_GREGORIAN, 0xDEADBEEF)) {
        return 0xDEAD000A;
    }
    if (g_call_count != 0) {
        return 0xDEAD000B;
    }

    /* An unsupported calendar fails the same way. */
    if (EnumCalendarInfoW(returns_true_callback, LOCALE_USER_DEFAULT, 2 /* not CAL_GREGORIAN */, CAL_SSHORTDATE)) {
        return 0xDEAD000C;
    }
    if (g_call_count != 0) {
        return 0xDEAD000D;
    }

    /* Ordinary guest code after the call still works normally - the
     * callback detour really returned to the real caller. */
    unsigned total = 0;
    for (unsigned i = 1; i <= 10; i++) {
        total += i;
    }
    if (total != 55) {
        return 0xDEAD000E;
    }

    return 0x600DF00D;
}
