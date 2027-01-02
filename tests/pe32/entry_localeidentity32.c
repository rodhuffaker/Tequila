/* PE32 (32-bit) fixture for tequila-loader32's KERNEL32.dll
 * UI-language/locale-identity cluster: GetUserDefaultUILanguage/
 * GetSystemDefaultUILanguage/GetUserDefaultLangID/GetThreadLocale/
 * SetThreadLocale/IsValidLocale/GetCPInfo/GetCPInfoExW - the real
 * installer's own "decide which language and code page to use"
 * boilerplate.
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
 * as an unrelated made-up value; GetCPInfo/GetCPInfoExW report the
 * real facts about code page 1252 (MaxCharSize 1, '?' default char,
 * an all-zero LeadByte table, the real "ANSI Latin 1" name) and
 * genuinely fail for an unrelated made-up code page. Returns
 * 0xDEAD000N naming exactly which step failed, or 0x600DF00D on full
 * success. */

typedef unsigned long DWORD;
typedef unsigned short LANGID;
typedef unsigned long LCID;
typedef unsigned short wchar_t_;
typedef struct {
    DWORD MaxCharSize;
    unsigned char DefaultChar[2];
    unsigned char LeadByte[12];
} CPINFO;
typedef struct {
    DWORD MaxCharSize;
    unsigned char DefaultChar[2];
    unsigned char LeadByte[12];
    wchar_t_ UnicodeDefaultChar;
    DWORD CodePage;
    wchar_t_ CodePageName[260];
} CPINFOEXW;

__declspec(dllimport) LANGID __stdcall GetUserDefaultUILanguage(void);
__declspec(dllimport) LANGID __stdcall GetSystemDefaultUILanguage(void);
__declspec(dllimport) LANGID __stdcall GetUserDefaultLangID(void);
__declspec(dllimport) LCID __stdcall GetThreadLocale(void);
__declspec(dllimport) int __stdcall SetThreadLocale(LCID);
__declspec(dllimport) int __stdcall IsValidLocale(LCID, DWORD);
__declspec(dllimport) int __stdcall GetCPInfo(unsigned int, CPINFO *);
__declspec(dllimport) int __stdcall GetCPInfoExW(unsigned int, DWORD, CPINFOEXW *);

#define LCID_EN_US 0x0409
#define LOCALE_NEUTRAL 0x0000
#define LOCALE_USER_DEFAULT 0x0400
#define LOCALE_SYSTEM_DEFAULT 0x0800
#define MADE_UP_LCID 0x7F7F
#define CP_ACP 0
#define CODE_PAGE_1252 1252
#define MADE_UP_CODE_PAGE 54321

static int wide_eq(const wchar_t_ *a, const wchar_t_ *b) {
    while (*a && *a == *b) {
        a++;
        b++;
    }
    return *a == *b;
}

static void widen(const char *narrow, wchar_t_ *wide) {
    do {
        *wide++ = (wchar_t_)(unsigned char)*narrow;
    } while (*narrow++);
}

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

    CPINFO cpinfo;
    for (unsigned i = 0; i < sizeof(cpinfo); i++) {
        ((unsigned char *)&cpinfo)[i] = 0xCC; /* poison, to catch an under-write. */
    }
    if (!GetCPInfo(CP_ACP, &cpinfo) || cpinfo.MaxCharSize != 1 || cpinfo.DefaultChar[0] != '?' ||
        cpinfo.DefaultChar[1] != 0) {
        return 0xDEAD000C;
    }
    for (unsigned i = 0; i < sizeof(cpinfo.LeadByte); i++) {
        if (cpinfo.LeadByte[i] != 0) {
            return 0xDEAD000D; /* a single-byte code page has no lead bytes. */
        }
    }
    if (GetCPInfo(MADE_UP_CODE_PAGE, &cpinfo)) {
        return 0xDEAD000E;
    }

    CPINFOEXW cpinfoex;
    if (!GetCPInfoExW(CODE_PAGE_1252, 0, &cpinfoex) || cpinfoex.MaxCharSize != 1 ||
        cpinfoex.UnicodeDefaultChar != '?' || cpinfoex.CodePage != CODE_PAGE_1252) {
        return 0xDEAD000F;
    }
    wchar_t_ expected_name[16];
    widen("ANSI Latin 1", expected_name);
    if (!wide_eq(cpinfoex.CodePageName, expected_name)) {
        return 0xDEAD0010;
    }
    if (GetCPInfoExW(MADE_UP_CODE_PAGE, 0, &cpinfoex)) {
        return 0xDEAD0011;
    }

    return 0x600DF00D;
}
