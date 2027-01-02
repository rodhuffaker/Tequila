/* PE32 (32-bit) fixture for tequila-loader32's GetStartupInfoW
 * (KERNEL32.dll) and UnhandledExceptionFilter (KERNEL32.dll)
 * bindings.
 *
 * Checks: GetStartupInfoW fills the real STARTUPINFOW's own cb field
 * with the real struct size (68 bytes) and leaves every other field
 * genuinely zero (this loader has no real launching parent process
 * to report anything else from); UnhandledExceptionFilter resumes
 * with the real EXCEPTION_EXECUTE_HANDLER default. Returns
 * 0xDEAD000N naming exactly which step failed, or 0x600DF00D on full
 * success. */

typedef unsigned long DWORD;
typedef unsigned short WORD;
typedef void *HANDLE;
typedef unsigned short wchar_t_;
typedef struct {
    DWORD cb;
    wchar_t_ *lpReserved;
    wchar_t_ *lpDesktop;
    wchar_t_ *lpTitle;
    DWORD dwX;
    DWORD dwY;
    DWORD dwXSize;
    DWORD dwYSize;
    DWORD dwXCountChars;
    DWORD dwYCountChars;
    DWORD dwFillAttribute;
    DWORD dwFlags;
    WORD wShowWindow;
    WORD cbReserved2;
    void *lpReserved2;
    HANDLE hStdInput;
    HANDLE hStdOutput;
    HANDLE hStdError;
} STARTUPINFOW;

__declspec(dllimport) void __stdcall GetStartupInfoW(STARTUPINFOW *);
__declspec(dllimport) long __stdcall UnhandledExceptionFilter(void *);

#define EXCEPTION_EXECUTE_HANDLER 1

unsigned entry(void) {
    STARTUPINFOW si;
    unsigned char *raw = (unsigned char *)&si;
    for (unsigned i = 0; i < sizeof(si); i++) {
        raw[i] = 0xCC; /* poison, to catch an under-write. */
    }

    GetStartupInfoW(&si);

    if (si.cb != sizeof(STARTUPINFOW)) {
        return 0xDEAD0001;
    }
    for (unsigned i = sizeof(si.cb); i < sizeof(si); i++) {
        if (raw[i] != 0) {
            return 0xDEAD0002; /* every other field must be genuinely zero. */
        }
    }

    if (UnhandledExceptionFilter((void *)0) != EXCEPTION_EXECUTE_HANDLER) {
        return 0xDEAD0003;
    }

    return 0x600DF00D;
}
