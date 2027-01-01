/* PE32 (32-bit) fixture for tequila-loader32's basic process/version/
 * time-query bindings: GetVersion, GetVersionExW, GetCurrentProcess,
 * GetCurrentThread, lstrlenW, LocalAlloc/LocalFree, Sleep,
 * QueryPerformanceCounter/QueryPerformanceFrequency, GetACP, and
 * GetLocalTime. Checks: GetVersion's real encoded Windows 10 22H2
 * build (confirmed to match tequila-runtime's own already-shipped
 * sibling binding); GetVersionExW filling the same fields, both the
 * base and extended (OSVERSIONINFOEXW) struct sizes; the real,
 * documented pseudo handles (HANDLE)-1/(HANDLE)-2; lstrlenW on a real
 * string, an empty string, and NULL; LocalAlloc/LocalFree giving back
 * real, distinct, writable memory, and a double free failing by
 * returning the pointer itself, not crashing; QueryPerformanceCounter
 * advancing monotonically across a real Sleep, and
 * QueryPerformanceFrequency's own fixed 10,000,000 Hz; GetACP's
 * 1252; and GetLocalTime filling a real, plausible current wall-clock
 * SYSTEMTIME (range-checked, not an exact expected value - this is
 * really now). Returns one of several distinct 0xDEAD000N sentinels
 * naming exactly which step failed, or 0x600DF00D if every step
 * succeeded. */

typedef unsigned short wchar_t_;
typedef unsigned long DWORD_;
typedef void *HANDLE_;

typedef struct {
    DWORD_ dwOSVersionInfoSize;
    DWORD_ dwMajorVersion;
    DWORD_ dwMinorVersion;
    DWORD_ dwBuildNumber;
    DWORD_ dwPlatformId;
    wchar_t_ szCSDVersion[128];
    unsigned short wServicePackMajor;
    unsigned short wServicePackMinor;
    unsigned short wSuiteMask;
    unsigned char wProductType;
    unsigned char wReserved;
} OsVersionInfoExW;

typedef struct {
    unsigned short wYear;
    unsigned short wMonth;
    unsigned short wDayOfWeek;
    unsigned short wDay;
    unsigned short wHour;
    unsigned short wMinute;
    unsigned short wSecond;
    unsigned short wMilliseconds;
} SystemTime;

__declspec(dllimport) DWORD_ __stdcall GetVersion(void);
__declspec(dllimport) int __stdcall GetVersionExW(OsVersionInfoExW *);
__declspec(dllimport) HANDLE_ __stdcall GetCurrentProcess(void);
__declspec(dllimport) HANDLE_ __stdcall GetCurrentThread(void);
__declspec(dllimport) int __stdcall lstrlenW(const wchar_t_ *);
__declspec(dllimport) void *__stdcall LocalAlloc(unsigned, unsigned);
__declspec(dllimport) void *__stdcall LocalFree(void *);
__declspec(dllimport) void __stdcall Sleep(DWORD_);
__declspec(dllimport) int __stdcall QueryPerformanceCounter(unsigned long long *);
__declspec(dllimport) int __stdcall QueryPerformanceFrequency(unsigned long long *);
__declspec(dllimport) DWORD_ __stdcall GetACP(void);
__declspec(dllimport) void __stdcall GetLocalTime(SystemTime *);

static const wchar_t_ TEQUILA[] = { 'T', 'e', 'q', 'u', 'i', 'l', 'a', 0 };
static const wchar_t_ EMPTY[] = { 0 };

int entry(void) {
    if (GetVersion() != 0x4A65000AUL) return 0xDEAD0001;

    OsVersionInfoExW base = { 0 };
    base.dwOSVersionInfoSize = 276;
    if (!GetVersionExW(&base)) return 0xDEAD0002;
    if (base.dwMajorVersion != 10 || base.dwMinorVersion != 0) return 0xDEAD0003;
    if (base.dwBuildNumber != 19045 || base.dwPlatformId != 2) return 0xDEAD0004;

    OsVersionInfoExW ext = { 0 };
    ext.dwOSVersionInfoSize = sizeof(OsVersionInfoExW);
    if (sizeof(OsVersionInfoExW) != 284) return 0xDEAD0005;
    if (!GetVersionExW(&ext)) return 0xDEAD0006;
    if (ext.wProductType != 1) return 0xDEAD0007;

    OsVersionInfoExW bad = { 0 };
    bad.dwOSVersionInfoSize = 1;
    if (GetVersionExW(&bad)) return 0xDEAD0008;

    if (GetCurrentProcess() != (HANDLE_)(long)-1) return 0xDEAD0009;
    if (GetCurrentThread() != (HANDLE_)(long)-2) return 0xDEAD000A;

    if (lstrlenW(TEQUILA) != 7) return 0xDEAD000B;
    if (lstrlenW(EMPTY) != 0) return 0xDEAD000C;
    if (lstrlenW(0) != 0) return 0xDEAD000D;

    void *a = LocalAlloc(0x40, 64);
    if (!a) return 0xDEAD000E;
    void *b = LocalAlloc(0x40, 64);
    if (!b || b == a) return 0xDEAD000F;
    unsigned char *pa = (unsigned char *)a;
    unsigned char *pb = (unsigned char *)b;
    pa[0] = 0x11;
    pb[0] = 0x22;
    if (pa[0] != 0x11 || pb[0] != 0x22) return 0xDEAD0010;
    if (LocalFree(a) != 0) return 0xDEAD0011;
    if (LocalFree(a) == 0) return 0xDEAD0012; /* double free must report failure. */
    if (LocalFree(b) != 0) return 0xDEAD0013;

    unsigned long long freq = 0;
    if (!QueryPerformanceFrequency(&freq)) return 0xDEAD0014;
    if (freq != 10000000ULL) return 0xDEAD0015;

    unsigned long long before = 0, after = 0;
    if (!QueryPerformanceCounter(&before)) return 0xDEAD0016;
    Sleep(5);
    if (!QueryPerformanceCounter(&after)) return 0xDEAD0017;
    if (after <= before) return 0xDEAD0018;

    if (GetACP() != 1252) return 0xDEAD0019;

    SystemTime now = { 0 };
    GetLocalTime(&now);
    if (now.wYear < 2020 || now.wYear > 2100) return 0xDEAD001A;
    if (now.wMonth < 1 || now.wMonth > 12) return 0xDEAD001B;
    if (now.wDay < 1 || now.wDay > 31) return 0xDEAD001C;
    if (now.wDayOfWeek > 6) return 0xDEAD001D;
    if (now.wHour > 23 || now.wMinute > 59 || now.wSecond > 59) return 0xDEAD001E;

    return 0x600DF00D;
}
