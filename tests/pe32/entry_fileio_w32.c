/* PE32 (32-bit) fixture for tequila-loader32's CreateFileW/
 * SetFilePointerEx/GetFileAttributesW bindings - the wide-string and
 * real-seek counterparts entry_fileio32.c's CreateFileA/ReadFile/
 * CloseHandle didn't cover. Writes a known message through a real
 * wide path, then: SetFilePointerEx(FILE_BEGIN) to re-read a middle
 * slice, SetFilePointerEx(FILE_CURRENT) with a relative offset, and
 * SetFilePointerEx(FILE_END) with a negative offset to read the
 * file's own real tail; GetFileAttributesW on that same file (expects
 * FILE_ATTRIBUTE_NORMAL, not a directory), on "/tmp" (expects
 * FILE_ATTRIBUTE_DIRECTORY), and on a path that genuinely does not
 * exist (expects INVALID_FILE_ATTRIBUTES). Returns one of several
 * distinct 0xDEAD000N sentinels naming exactly which step failed, or
 * 0x600DF00D if every step succeeded.
 *
 * Paths are fixed, narrow `char` literals widened by hand at runtime
 * (this freestanding fixture has no CRT to do it for us) - the same
 * "real effects are fine, this is testing real behavior" choice
 * entry_fileio32.c already makes; tequila-loader32's own tests
 * already serialize through TEST_SERIAL. */

typedef unsigned short wchar_t_;

__declspec(dllimport) void *__stdcall CreateFileW(
    const wchar_t_ *lpFileName,
    unsigned long dwDesiredAccess,
    unsigned long dwShareMode,
    void *lpSecurityAttributes,
    unsigned long dwCreationDisposition,
    unsigned long dwFlagsAndAttributes,
    void *hTemplateFile);
__declspec(dllimport) int __stdcall WriteFile(
    void *hFile,
    const void *lpBuffer,
    unsigned long nNumberOfBytesToWrite,
    unsigned long *lpNumberOfBytesWritten,
    void *lpOverlapped);
__declspec(dllimport) int __stdcall ReadFile(
    void *hFile,
    void *lpBuffer,
    unsigned long nNumberOfBytesToRead,
    unsigned long *lpNumberOfBytesRead,
    void *lpOverlapped);
__declspec(dllimport) int __stdcall CloseHandle(void *hObject);
/* A real LARGE_INTEGER passed by value is, on 32-bit stdcall, two
 * consecutive stack slots in exactly the order/layout a plain 64-bit
 * integer already has - declaring it `long long` here is binary
 * identical to the real struct, not a simplification. */
__declspec(dllimport) int __stdcall SetFilePointerEx(
    void *hFile,
    long long liDistanceToMove,
    long long *lpNewFilePointer,
    unsigned long dwMoveMethod);
__declspec(dllimport) unsigned long __stdcall GetFileAttributesW(const wchar_t_ *lpFileName);

#define GENERIC_READ 0x80000000
#define GENERIC_WRITE 0x40000000
#define CREATE_ALWAYS 2
#define OPEN_EXISTING 3
#define INVALID_HANDLE_VALUE ((void *)-1)
#define FILE_BEGIN 0
#define FILE_CURRENT 1
#define FILE_END 2
#define FILE_ATTRIBUTE_DIRECTORY 0x10
#define FILE_ATTRIBUTE_NORMAL 0x80
#define INVALID_FILE_ATTRIBUTES 0xFFFFFFFFUL

static void widen(const char *narrow, wchar_t_ *wide) {
    do {
        *wide++ = (wchar_t_)(unsigned char)*narrow;
    } while (*narrow++);
}

static const char path_narrow[] = "/tmp/tequila_entry_fileio_w32_test.bin";
static const char dir_narrow[] = "/tmp";
static const char missing_narrow[] = "/tmp/tequila_entry_fileio_w32_test_MISSING.bin";
static const char message[] = "0123456789ABCDEF";

unsigned entry(void) {
    wchar_t_ path[64];
    widen(path_narrow, path);

    void *h = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    if (h == INVALID_HANDLE_VALUE) {
        return 0xDEAD0001;
    }
    unsigned long written = 0;
    int write_ok = WriteFile(h, message, sizeof(message) - 1, &written, 0);
    if (!write_ok || written != sizeof(message) - 1) {
        CloseHandle(h);
        return 0xDEAD0002;
    }

    /* FILE_BEGIN: seek to offset 5 ("56789ABCDEF..."), read 5 bytes. */
    long long newpos = -1;
    if (!SetFilePointerEx(h, 5, &newpos, FILE_BEGIN) || newpos != 5) {
        CloseHandle(h);
        return 0xDEAD0003;
    }
    char buf[8] = {0};
    unsigned long got = 0;
    if (!ReadFile(h, buf, 5, &got, 0) || got != 5) {
        CloseHandle(h);
        return 0xDEAD0004;
    }
    for (int i = 0; i < 5; i++) {
        if (buf[i] != message[5 + i]) {
            CloseHandle(h);
            return 0xDEAD0005;
        }
    }

    /* FILE_CURRENT: we're now at offset 10; move back by -8 to 2. */
    if (!SetFilePointerEx(h, -8, &newpos, FILE_CURRENT) || newpos != 2) {
        CloseHandle(h);
        return 0xDEAD0006;
    }
    if (!ReadFile(h, buf, 3, &got, 0) || got != 3 || buf[0] != message[2] || buf[1] != message[3] ||
        buf[2] != message[4]) {
        CloseHandle(h);
        return 0xDEAD0007;
    }

    /* FILE_END: the real file's own last 4 bytes, "CDEF". */
    if (!SetFilePointerEx(h, -4, &newpos, FILE_END) || newpos != (long long)(sizeof(message) - 1 - 4)) {
        CloseHandle(h);
        return 0xDEAD0008;
    }
    if (!ReadFile(h, buf, 4, &got, 0) || got != 4 || buf[0] != 'C' || buf[1] != 'D' || buf[2] != 'E' ||
        buf[3] != 'F') {
        CloseHandle(h);
        return 0xDEAD0009;
    }

    /* A real, documented rejection: an unrecognized dwMoveMethod. */
    if (SetFilePointerEx(h, 0, &newpos, 99)) {
        CloseHandle(h);
        return 0xDEAD000A;
    }

    CloseHandle(h);

    if (GetFileAttributesW(path) != FILE_ATTRIBUTE_NORMAL) {
        return 0xDEAD000B;
    }

    wchar_t_ dir[16];
    widen(dir_narrow, dir);
    if (GetFileAttributesW(dir) != FILE_ATTRIBUTE_DIRECTORY) {
        return 0xDEAD000C;
    }

    wchar_t_ missing[64];
    widen(missing_narrow, missing);
    if (GetFileAttributesW(missing) != INVALID_FILE_ATTRIBUTES) {
        return 0xDEAD000D;
    }

    return 0x600DF00D;
}
