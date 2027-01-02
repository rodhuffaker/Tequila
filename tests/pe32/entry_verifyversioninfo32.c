/* PE32 (32-bit) fixture for tequila-loader32's VerifyVersionInfoW
 * (KERNEL32.dll) binding.
 *
 * Checks against this loader's own real, fixed, already-committed
 * GetVersionExW values (major=10, minor=0, build=19045, platform=2,
 * productType=1, suiteMask=0, both service pack fields 0): per-field
 * VER_GREATER_EQUAL/VER_EQUAL comparisons for BUILDNUMBER/PLATFORMID/
 * PRODUCT_TYPE each passing and failing; the chained MAJORVERSION ->
 * MINORVERSION cascade (real Windows's own documented behavior:
 * MINORVERSION is only even consulted once MAJORVERSION's own
 * comparison allows it); SUITENAME's VER_AND/VER_OR semantics; the
 * real ERROR_BAD_ARGUMENTS paths (a zero type mask, a zero condition
 * mask, an unrecognized suite condition). Returns 0xDEAD000N naming
 * exactly which step failed, or 0x600DF00D on full success. */

typedef unsigned long long ULONGLONG;
typedef unsigned short wchar_t_;

typedef struct {
    unsigned long dwOSVersionInfoSize;
    unsigned long dwMajorVersion;
    unsigned long dwMinorVersion;
    unsigned long dwBuildNumber;
    unsigned long dwPlatformId;
    wchar_t_ szCSDVersion[128];
    unsigned short wServicePackMajor;
    unsigned short wServicePackMinor;
    unsigned short wSuiteMask;
    unsigned char wProductType;
    unsigned char wReserved;
} OsVersionInfoExW;

__declspec(dllimport) ULONGLONG __stdcall VerSetConditionMask(ULONGLONG, unsigned long, unsigned char);
__declspec(dllimport) int __stdcall VerifyVersionInfoW(OsVersionInfoExW *, unsigned long, ULONGLONG);

#define VER_MINORVERSION 0x0000001
#define VER_MAJORVERSION 0x0000002
#define VER_BUILDNUMBER 0x0000004
#define VER_PLATFORMID 0x0000008
#define VER_SUITENAME 0x0000040
#define VER_PRODUCT_TYPE 0x0000080

#define VER_EQUAL 1
#define VER_GREATER_EQUAL 3
#define VER_AND 6
#define VER_OR 7

static void reset(OsVersionInfoExW *v) {
    for (unsigned i = 0; i < sizeof(*v); i++) {
        ((unsigned char *)v)[i] = 0;
    }
    v->dwOSVersionInfoSize = sizeof(*v);
}

unsigned entry(void) {
    OsVersionInfoExW v;

    /* BUILDNUMBER: real build is 19045. */
    reset(&v);
    v.dwBuildNumber = 19045;
    ULONGLONG mask = VerSetConditionMask(0, VER_BUILDNUMBER, VER_GREATER_EQUAL);
    if (!VerifyVersionInfoW(&v, VER_BUILDNUMBER, mask)) {
        return 0xDEAD0001;
    }
    v.dwBuildNumber = 99999;
    if (VerifyVersionInfoW(&v, VER_BUILDNUMBER, mask)) {
        return 0xDEAD0002;
    }

    /* PLATFORMID: real platform is 2 (VER_PLATFORM_WIN32_NT). */
    reset(&v);
    v.dwPlatformId = 2;
    mask = VerSetConditionMask(0, VER_PLATFORMID, VER_EQUAL);
    if (!VerifyVersionInfoW(&v, VER_PLATFORMID, mask)) {
        return 0xDEAD0003;
    }
    v.dwPlatformId = 1;
    if (VerifyVersionInfoW(&v, VER_PLATFORMID, mask)) {
        return 0xDEAD0004;
    }

    /* PRODUCT_TYPE: real product type is 1 (VER_NT_WORKSTATION). */
    reset(&v);
    v.wProductType = 1;
    mask = VerSetConditionMask(0, VER_PRODUCT_TYPE, VER_EQUAL);
    if (!VerifyVersionInfoW(&v, VER_PRODUCT_TYPE, mask)) {
        return 0xDEAD0005;
    }
    v.wProductType = 2;
    if (VerifyVersionInfoW(&v, VER_PRODUCT_TYPE, mask)) {
        return 0xDEAD0006;
    }

    /* Chained MAJORVERSION -> MINORVERSION: real is 10.0. */
    reset(&v);
    v.dwMajorVersion = 10;
    v.dwMinorVersion = 0;
    mask = VerSetConditionMask(0, VER_MAJORVERSION, VER_GREATER_EQUAL);
    mask = VerSetConditionMask(mask, VER_MINORVERSION, VER_GREATER_EQUAL);
    if (!VerifyVersionInfoW(&v, VER_MAJORVERSION | VER_MINORVERSION, mask)) {
        return 0xDEAD0007;
    }
    /* A too-high required minor version, with the real major version
     * matching exactly, must fail (the cascade only short-circuits
     * past MINORVERSION when MAJORVERSION itself did not match
     * exactly). */
    v.dwMinorVersion = 5;
    if (VerifyVersionInfoW(&v, VER_MAJORVERSION | VER_MINORVERSION, mask)) {
        return 0xDEAD0008;
    }
    /* A too-high required major version alone must fail too, and
     * short-circuits past MINORVERSION entirely (satisfied by a
     * minor version that could never itself pass). */
    reset(&v);
    v.dwMajorVersion = 11;
    v.dwMinorVersion = 0;
    if (VerifyVersionInfoW(&v, VER_MAJORVERSION | VER_MINORVERSION, mask)) {
        return 0xDEAD0009;
    }

    /* SUITENAME: real suite mask is 0. VER_AND: 0 matches only an
     * all-zero requirement. */
    reset(&v);
    mask = VerSetConditionMask(0, VER_SUITENAME, VER_AND);
    if (!VerifyVersionInfoW(&v, VER_SUITENAME, mask)) {
        return 0xDEAD000A;
    }
    v.wSuiteMask = 0x0002;
    if (VerifyVersionInfoW(&v, VER_SUITENAME, mask)) {
        return 0xDEAD000B;
    }
    /* VER_OR: a zero requirement always matches; a nonzero one never
     * can against a real suite mask of 0. */
    mask = VerSetConditionMask(0, VER_SUITENAME, VER_OR);
    v.wSuiteMask = 0;
    if (!VerifyVersionInfoW(&v, VER_SUITENAME, mask)) {
        return 0xDEAD000C;
    }
    v.wSuiteMask = 0x0002;
    if (VerifyVersionInfoW(&v, VER_SUITENAME, mask)) {
        return 0xDEAD000D;
    }

    /* The real ERROR_BAD_ARGUMENTS paths. */
    reset(&v);
    if (VerifyVersionInfoW(&v, 0, mask)) {
        return 0xDEAD000E; /* a zero type mask. */
    }
    if (VerifyVersionInfoW(&v, VER_SUITENAME, 0)) {
        return 0xDEAD000F; /* a zero condition mask. */
    }
    ULONGLONG bad_suite_condition = VerSetConditionMask(0, VER_SUITENAME, VER_EQUAL);
    if (VerifyVersionInfoW(&v, VER_SUITENAME, bad_suite_condition)) {
        return 0xDEAD0010; /* VER_EQUAL is not a real suite condition. */
    }

    return 0x600DF00D;
}
