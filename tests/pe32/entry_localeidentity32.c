/* PE32 (32-bit) fixture for tequila-loader32's KERNEL32.dll
 * UI-language/locale-identity cluster: GetUserDefaultUILanguage/
 * GetSystemDefaultUILanguage/GetUserDefaultLangID/GetThreadLocale/
 * SetThreadLocale/IsValidLocale - the real installer's own
 * "decide which language to show" boilerplate.
 *
 * Checks: all three "default" queries report the same fixed real
 * LCID (0x0409, English - United States, the one locale this loader
 * models); GetThreadLocale starts out reporting that same default
 * without any prior SetThreadLocale call; SetThreadLocale genuinely
 * rejects an unrelated made-up LCID; SetThreadLocale accepts the
 * real LOCALE_USER_DEFAULT meta-value and a later GetThreadLocale
 * call sees the change; IsValidLocale is TRUE only for the one real
 * LCID this loader models and FALSE for the real meta-values
 * (LOCALE_NEUTRAL/LOCALE_USER_DEFAULT/LOCALE_SYSTEM_DEFAULT) as well
 * as an unrelated made-up value. Returns 0xDEAD000N naming exactly
 * which step failed, or 0x600DF00D on full success. */

typedef unsigned long DWORD;
typedef unsigned short LANGID;
typedef unsigned long LCID;

__declspec(dllimport) LANGID __stdcall GetUserDefaultUILanguage(void);
__declspec(dllimport) LANGID __stdcall GetSystemDefaultUILanguage(void);
__declspec(dllimport) LANGID __stdcall GetUserDefaultLangID(void);
__declspec(dllimport) LCID __stdcall GetThreadLocale(void);
__declspec(dllimport) int __stdcall SetThreadLocale(LCID);
__declspec(dllimport) int __stdcall IsValidLocale(LCID, DWORD);

#define LCID_EN_US 0x0409
#define LOCALE_NEUTRAL 0x0000
#define LOCALE_USER_DEFAULT 0x0400
#define LOCALE_SYSTEM_DEFAULT 0x0800
#define MADE_UP_LCID 0x7F7F

unsigned entry(void) {
    if (GetUserDefaultUILanguage() != LCID_EN_US) {
        return 0xDEAD0001;
    }
    if (GetSystemDefaultUILanguage() != LCID_EN_US) {
        return 0xDEAD0002;
    }
    if (GetUserDefaultLangID() != LCID_EN_US) {
        return 0xDEAD0003;
    }
    if (GetThreadLocale() != LCID_EN_US) {
        return 0xDEAD0004; /* real default, before any SetThreadLocale call. */
    }

    if (SetThreadLocale(MADE_UP_LCID)) {
        return 0xDEAD0005; /* a made-up LCID must never be accepted. */
    }
    if (GetThreadLocale() != LCID_EN_US) {
        return 0xDEAD0006; /* the rejected call must leave the real state untouched. */
    }

    if (!SetThreadLocale(LOCALE_USER_DEFAULT)) {
        return 0xDEAD0007; /* the real meta-value must resolve to the one real locale. */
    }
    if (GetThreadLocale() != LCID_EN_US) {
        return 0xDEAD0008;
    }

    if (!IsValidLocale(LCID_EN_US, 0)) {
        return 0xDEAD0009;
    }
    if (IsValidLocale(LOCALE_NEUTRAL, 0) || IsValidLocale(LOCALE_USER_DEFAULT, 0) ||
        IsValidLocale(LOCALE_SYSTEM_DEFAULT, 0)) {
        return 0xDEAD000A; /* real Windows's own documented rule: none of these ever validate. */
    }
    if (IsValidLocale(MADE_UP_LCID, 0)) {
        return 0xDEAD000B;
    }

    return 0x600DF00D;
}
