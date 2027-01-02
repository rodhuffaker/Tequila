/* PE32 (32-bit) fixture for tequila-loader32's KERNEL32.dll path/
 * file-size-info cluster: GetFileSizeEx/GetCurrentDirectoryW/
 * GetSystemDirectoryW/GetSystemWindowsDirectoryW.
 *
 * Checks: GetFileSizeEx reports a real file's own real size after
 * writing known bytes to it, and genuinely fails on a bad handle;
 * GetCurrentDirectoryW's real buffer-size-query convention (a
 * NULL/too-small destination reports the real required length,
 * including its own NUL, without writing anything; a large enough
 * one gets the real path and its NUL, and reports the length
 * without it) and that the reported path is non-empty and starts
 * with a real path separator; GetSystemDirectoryW/
 * GetSystemWindowsDirectoryW report the real, fixed
 * "C:\Windows\System32"/"C:\Windows" strings through the identical
 * buffer-size convention. Returns 0xDEAD000N naming exactly which
 * step failed, or 0x600DF00D on full success. */

typedef unsigned long DWORD;
typedef void *HANDLE;
typedef unsigned short wchar_t_;
typedef long long LONGLONG;

__declspec(dllimport) HANDLE __stdcall CreateFileW(
    const wchar_t_ *, DWORD, DWORD, void *, DWORD, DWORD, HANDLE);
__declspec(dllimport) int __stdcall WriteFile(HANDLE, const void *, DWORD, DWORD *, void *);
__declspec(dllimport) int __stdcall CloseHandle(HANDLE);
__declspec(dllimport) int __stdcall GetFileSizeEx(HANDLE, LONGLONG *);
__declspec(dllimport) DWORD __stdcall GetCurrentDirectoryW(DWORD, wchar_t_ *);
__declspec(dllimport) DWORD __stdcall GetSystemDirectoryW(wchar_t_ *, DWORD);
__declspec(dllimport) DWORD __stdcall GetSystemWindowsDirectoryW(wchar_t_ *, DWORD);

#define GENERIC_WRITE 0x40000000
#define CREATE_ALWAYS 2
#define INVALID_HANDLE_VALUE ((HANDLE)(long)-1)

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
    wchar_t_ path[64];
    widen("/tmp/tequila_pathinfo_w32_fixture.bin", path);

    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    if (h == INVALID_HANDLE_VALUE) {
        return 0xDEAD0001;
    }

    const char data[] = "0123456789";
    DWORD written = 0;
    if (!WriteFile(h, data, sizeof(data) - 1, &written, 0) || written != sizeof(data) - 1) {
        return 0xDEAD0002;
    }

    LONGLONG size = -1;
    if (!GetFileSizeEx(h, &size) || size != (LONGLONG)(sizeof(data) - 1)) {
        return 0xDEAD0003;
    }

    if (GetFileSizeEx((HANDLE)(long)-777, &size)) {
        return 0xDEAD0004; /* a bad handle must never report a size. */
    }

    CloseHandle(h);

    DWORD needed = GetCurrentDirectoryW(0, 0);
    if (needed < 2) {
        return 0xDEAD0005; /* at least "/" plus its own NUL. */
    }

    wchar_t_ cwd[512];
    if (needed > sizeof(cwd) / sizeof(cwd[0])) {
        return 0xDEAD0006;
    }
    DWORD written_len = GetCurrentDirectoryW(needed, cwd);
    if (written_len != needed - 1) {
        return 0xDEAD0007; /* a large enough buffer reports the length without the NUL. */
    }
    if (cwd[0] != '/') {
        return 0xDEAD0008; /* the real host's own real cwd, not a fabricated Windows path. */
    }

    wchar_t_ too_small[1];
    DWORD too_small_result = GetCurrentDirectoryW(1, too_small);
    if (too_small_result != needed) {
        return 0xDEAD0009; /* a too-small buffer reports the same real required length. */
    }

    wchar_t_ sysdir[32];
    DWORD sysdir_len = GetSystemDirectoryW(sysdir, sizeof(sysdir) / sizeof(sysdir[0]));
    wchar_t_ expected_sysdir[32];
    widen("C:\\Windows\\System32", expected_sysdir);
    if (!wide_eq(sysdir, expected_sysdir) || sysdir_len != 19) {
        return 0xDEAD000A;
    }

    wchar_t_ windir[32];
    DWORD windir_len = GetSystemWindowsDirectoryW(windir, sizeof(windir) / sizeof(windir[0]));
    wchar_t_ expected_windir[32];
    widen("C:\\Windows", expected_windir);
    if (!wide_eq(windir, expected_windir) || windir_len != 10) {
        return 0xDEAD000B;
    }

    wchar_t_ tiny[1];
    DWORD tiny_result = GetSystemDirectoryW(tiny, 1);
    if (tiny_result != 20) {
        return 0xDEAD000C; /* too small: the real required length, including its own NUL. */
    }

    return 0x600DF00D;
}
