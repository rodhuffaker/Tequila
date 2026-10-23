/*
 * Exercises files, devices, directories and the standard streams through
 * kernel32 and exits with 0 if every check held (see `check`). The test harness maps drive C: to a directory containing
 * data/Input.TXT ("Hello, Tequila!\n", 16 bytes). Comments say what each
 * check is about; docs/BEHAVIOR_LEDGER.md says how well each is known.
 */
#include <stdint.h>

typedef void *HANDLE;
typedef unsigned DWORD;
typedef int BOOL;
typedef uint64_t ULONGLONG;
typedef const unsigned short *LPCWSTR;
typedef unsigned short WCHAR;

/* A non-null lpOverlapped on a handle opened without FILE_FLAG_OVERLAPPED
 * is still meaningful: Offset/OffsetHigh give a byte position for an
 * ordinary synchronous positioned read or write (hEvent is ignored). */
typedef struct {
    uint64_t Internal;
    uint64_t InternalHigh;
    DWORD Offset;
    DWORD OffsetHigh;
    void *hEvent;
} OVERLAPPED;

__declspec(dllimport) HANDLE __stdcall CreateFileW(LPCWSTR name, DWORD access, DWORD share, void *sec,
                                                   DWORD disposition, DWORD flags, HANDLE tmpl);
__declspec(dllimport) BOOL __stdcall ReadFile(HANDLE h, void *buf, DWORD n, DWORD *read, void *ov);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) BOOL __stdcall SetFilePointerEx(HANDLE h, int64_t dist, int64_t *newpos, DWORD method);
__declspec(dllimport) DWORD __stdcall SetFilePointer(HANDLE h, int32_t dist, int32_t *high, DWORD method);
__declspec(dllimport) BOOL __stdcall GetFileSizeEx(HANDLE h, int64_t *size);
__declspec(dllimport) BOOL __stdcall SetEndOfFile(HANDLE h);
__declspec(dllimport) DWORD __stdcall GetFileType(HANDLE h);
__declspec(dllimport) BOOL __stdcall CloseHandle(HANDLE h);
__declspec(dllimport) BOOL __stdcall DuplicateHandle(HANDLE sp, HANDLE s, HANDLE tp, HANDLE *t, DWORD access, BOOL inherit, DWORD options);
__declspec(dllimport) HANDLE __stdcall GetCurrentProcess(void);
__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall DeleteFileW(LPCWSTR name);
__declspec(dllimport) DWORD __stdcall GetFileAttributesW(LPCWSTR name);
__declspec(dllimport) BOOL __stdcall CreateDirectoryW(LPCWSTR name, void *sec);
__declspec(dllimport) BOOL __stdcall RemoveDirectoryW(LPCWSTR name);
__declspec(dllimport) DWORD __stdcall GetCurrentDirectoryW(DWORD n, WCHAR *buf);
__declspec(dllimport) BOOL __stdcall SetCurrentDirectoryW(LPCWSTR name);
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);

#define GENERIC_READ 0x80000000u
#define GENERIC_WRITE 0x40000000u
#define FILE_APPEND_DATA 4
#define CREATE_NEW 1
#define CREATE_ALWAYS 2
#define OPEN_EXISTING 3
#define OPEN_ALWAYS 4
#define TRUNCATE_EXISTING 5
#define FILE_BEGIN 0
#define FILE_END 2
#define INVALID ((HANDLE)(uintptr_t)-1)

/* Exit code: 0 if every check held, else 1 + the number of the first that
 * did not. Each failure also prints "check N failed" to standard error. */
static DWORD first_failed = 0;
static void check(int ok, int n) {
    if (ok) return;
    if (!first_failed) first_failed = (DWORD)n + 1;
    char msg[] = "check NN failed\n";
    msg[6] = (char)('0' + n / 10);
    msg[7] = (char)('0' + n % 10);
    DWORD written;
    WriteFile(GetStdHandle((DWORD)-12), msg, sizeof msg - 1, &written, 0);
}
static int last_is(DWORD code) { return GetLastError() == code; }

/* L"..." would need wchar_t = 16 bits; this is the same without relying on it. */
#define W(s) ((LPCWSTR)u##s)

static int same(const char *a, const char *b, unsigned n) {
    for (unsigned i = 0; i < n; i++) if (a[i] != b[i]) return 0;
    return 1;
}

static char big[5 * 512 * 1024]; /* 2.5 MiB: several 1 MiB transfer chunks */

/* Reads the whole file at `name` into `buf` (up to `cap`); returns its size or -1. */
static int64_t slurp(LPCWSTR name, char *buf, DWORD cap) {
    HANDLE h = CreateFileW(name, GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0);
    if (h == INVALID) return -1;
    DWORD got = 0;
    BOOL ok = ReadFile(h, buf, cap, &got, 0);
    CloseHandle(h);
    return ok ? (int64_t)got : -1;
}

unsigned entry(void) {
    char buf[64];
    DWORD n = 0;
    int64_t pos = 0, size = 0;
    HANDLE cp = GetCurrentProcess();

    /* --- reading, with a name spelled in a different case than on disk --- */
    HANDLE h = CreateFileW(W("C:\\DATA\\input.txt"), GENERIC_READ, 1, 0, OPEN_EXISTING, 0, 0);
    check(h != INVALID && h != 0, 0);
    check(GetFileSizeEx(h, &size) && size == 16, 1);
    check(ReadFile(h, buf, 5, &n, 0) && n == 5 && same(buf, "Hello", 5), 2);
    check(ReadFile(h, buf, 100, &n, 0) && n == 11 && same(buf, ", Tequila!\n", 11), 3); /* the position advanced */
    check(ReadFile(h, buf, 10, &n, 0) && n == 0, 4);                                    /* end of file: success, zero bytes */
    check(SetFilePointerEx(h, 7, &pos, FILE_BEGIN) && pos == 7, 5);
    check(ReadFile(h, buf, 8, &n, 0) && n == 8 && same(buf, "Tequila!", 8), 6);
    check(SetFilePointerEx(h, -2, &pos, FILE_END) && pos == 14, 7);
    SetLastError(0);
    check(!WriteFile(h, "x", 1, &n, 0) && last_is(5), 8);                              /* a read-only handle cannot write */
    check(SetFilePointer(h, 3, 0, FILE_BEGIN) == 3, 9);
    SetLastError(0);
    check(SetFilePointer(h, -1, 0, FILE_BEGIN) == 0xFFFFFFFFu && last_is(131), 10);     /* before the start */
    SetLastError(0);
    check(!ReadFile(h, buf, 4, 0, 0) && last_is(87), 11);                                /* count pointer required */
    /* A synchronous handle still honors lpOverlapped: Offset/OffsetHigh
     * give a byte position for an ordinary, blocking positioned read
     * (hEvent is ignored). */
    OVERLAPPED ov = {0};
    check(ReadFile(h, buf, 4, &n, &ov) && n == 4 && same(buf, "Hell", 4), 12);
    check(GetFileType(h) == 1, 13);
    CloseHandle(h);

    /* --- dispositions and their error codes --- */
    SetLastError(0);
    check(CreateFileW(W("C:\\data\\input.txt"), GENERIC_WRITE, 0, 0, CREATE_NEW, 0, 0) == INVALID && last_is(80), 14);
    SetLastError(0);
    check(CreateFileW(W("C:\\data\\nope.txt"), GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0) == INVALID && last_is(2), 15);
    SetLastError(0);
    check(CreateFileW(W("C:\\nodir\\x.txt"), GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0) == INVALID && last_is(3), 16);
    SetLastError(99);
    h = CreateFileW(W("C:\\data\\Out.txt"), GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    check(h != INVALID && last_is(0), 17); /* created new: last error 0 */
    check(WriteFile(h, "abc", 3, &n, 0) && n == 3, 18);
    CloseHandle(h);
    h = CreateFileW(W("C:\\data\\OUT.TXT"), GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    check(h != INVALID && last_is(183) && GetFileSizeEx(h, &size) && size == 0, 19); /* existed: 183, truncated */
    CloseHandle(h);
    h = CreateFileW(W("C:\\data\\out.txt"), GENERIC_READ, 0, 0, OPEN_ALWAYS, 0, 0);
    check(h != INVALID && last_is(183), 20);
    CloseHandle(h);
    SetLastError(0);
    check(CreateFileW(W("C:\\data\\out.txt"), GENERIC_READ, 0, 0, TRUNCATE_EXISTING, 0, 0) == INVALID && last_is(87), 21);

    /* --- append, and a position shared by duplicated handles --- */
    h = CreateFileW(W("C:\\data\\app.txt"), GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    WriteFile(h, "start", 5, &n, 0);
    CloseHandle(h);
    h = CreateFileW(W("C:\\data\\app.txt"), FILE_APPEND_DATA, 0, 0, OPEN_EXISTING, 0, 0);
    SetFilePointerEx(h, 0, &pos, FILE_BEGIN); /* moving does not matter: appends go to the end */
    WriteFile(h, "+X", 2, &n, 0);
    CloseHandle(h);
    check(slurp(W("C:\\data\\app.txt"), buf, 64) == 7 && same(buf, "start+X", 7), 22);

    h = CreateFileW(W("C:\\data\\dup.txt"), GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    HANDLE d = 0;
    check(DuplicateHandle(cp, h, cp, &d, 0, 0, 2), 23);
    WriteFile(h, "12", 2, &n, 0);
    WriteFile(d, "34", 2, &n, 0); /* continues after the first write */
    CloseHandle(h);
    CloseHandle(d);
    check(slurp(W("C:\\data\\dup.txt"), buf, 64) == 4 && same(buf, "1234", 4), 24);

    /* --- SetEndOfFile --- */
    h = CreateFileW(W("C:\\data\\eof.txt"), GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    WriteFile(h, "0123456789", 10, &n, 0);
    SetFilePointerEx(h, 4, &pos, FILE_BEGIN);
    check(SetEndOfFile(h) && GetFileSizeEx(h, &size) && size == 4, 25);
    CloseHandle(h);

    /* --- the current directory and relative names --- */
    WCHAR cwd[32];
    check(GetCurrentDirectoryW(32, cwd) == 3 && cwd[0] == 'C' && cwd[1] == ':' && cwd[2] == '\\' && cwd[3] == 0, 26); /* starts at C:\ */
    check(SetCurrentDirectoryW(W("c:/DATA/")), 27);
    check(GetCurrentDirectoryW(32, cwd) == 7 && cwd[7] == 0 && cwd[5] == 'T', 28); /* as typed: C:\DATA */
    check(GetCurrentDirectoryW(4, cwd) == 8, 29);                                  /* too small: size needed, with the terminator */
    check(slurp(W("input.txt"), buf, 64) == 16, 30);
    check(slurp(W(".\\sub\\..\\INPUT.TXT"), buf, 64) == 16, 31);
    check(slurp(W("..\\data\\input.txt"), buf, 64) == 16, 32);
    check(slurp(W("\\data\\input.txt"), buf, 64) == 16, 33); /* rooted: the current drive's root */
    SetLastError(0);
    check(!SetCurrentDirectoryW(W("C:\\data\\input.txt")) && last_is(267), 34); /* a file is not a directory */
    check(SetCurrentDirectoryW(W("\\")), 35);

    /* --- attributes, directories, delete --- */
    check(GetFileAttributesW(W("C:\\data")) == 0x10, 36);
    check(GetFileAttributesW(W("C:\\data\\input.txt")) == 0x20, 37);
    SetLastError(0);
    check(GetFileAttributesW(W("C:\\data\\gone")) == 0xFFFFFFFFu && last_is(2), 38);
    check(CreateDirectoryW(W("C:\\data\\Sub"), 0), 39);
    SetLastError(0);
    check(!CreateDirectoryW(W("C:\\DATA\\sub"), 0) && last_is(183), 40);
    CloseHandle(CreateFileW(W("C:\\data\\sub\\f"), GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0));
    SetLastError(0);
    check(!RemoveDirectoryW(W("C:\\data\\sub")) && last_is(145), 41); /* not empty */
    check(DeleteFileW(W("C:\\data\\sub\\f")) && RemoveDirectoryW(W("C:\\data\\sub")), 42);
    SetLastError(0);
    check(!DeleteFileW(W("C:\\data\\sub\\f")) && last_is(3), 43); /* the directory is gone too */
    SetLastError(0);
    check(!DeleteFileW(W("C:\\data")) && last_is(5), 44);          /* not a file */
    check(DeleteFileW(W("C:\\data\\OUT.txt")), 45);

    /* --- names that are not valid, unsupported, or reach outside the drive --- */
    SetLastError(0);
    check(CreateFileW(W("C:\\bad|name"), GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0) == INVALID && last_is(123), 46);
    SetLastError(0);
    check(CreateFileW(W(""), GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0) == INVALID && last_is(3), 47);
    SetLastError(0);
    check(CreateFileW(0, GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0) == INVALID && last_is(3), 48);
    SetLastError(0);
    check(CreateFileW(W("\\\\server\\share\\x"), GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0) == INVALID && last_is(53), 49);
    SetLastError(0);
    check(CreateFileW(W("D:\\x"), GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0) == INVALID && last_is(3), 50); /* no such drive */
    h = CreateFileW(W("\\\\?\\C:\\data\\input.txt"), GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0);
    check(h != INVALID, 51);
    CloseHandle(h);
    SetLastError(0);
    check(CreateFileW(W("\\\\?\\C:\\data\\..\\data\\input.txt"), GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0) == INVALID && last_is(123), 52);
    check(slurp(W("C:\\..\\..\\..\\data\\input.txt"), buf, 64) == 16, 53); /* .. stops at the drive root */

    /* --- the null device and the standard streams --- */
    h = CreateFileW(W("NUL"), GENERIC_READ | GENERIC_WRITE, 0, 0, OPEN_EXISTING, 0, 0);
    check(h != INVALID && WriteFile(h, "gone", 4, &n, 0) && n == 4 && ReadFile(h, buf, 4, &n, 0) && n == 0 && GetFileType(h) == 2, 54);
    CloseHandle(h);
    HANDLE out = GetStdHandle((DWORD)-11);
    check(out != 0 && out != INVALID && GetFileType(out) != 0, 55);
    check(WriteFile(out, "hello from the guest\n", 21, &n, 0) && n == 21, 56);
    SetLastError(0);
    check(GetStdHandle(12345) == INVALID && last_is(6), 57);
    SetLastError(0);
    check(GetFileType((HANDLE)0x7FFF0) == 0 && last_is(6), 58);

    /* --- a write and read-back larger than one transfer chunk --- */
    for (uint32_t i = 0; i < sizeof big; i++) big[i] = (char)(i * 31 + (i >> 8));
    h = CreateFileW(W("C:\\data\\big.bin"), GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    check(WriteFile(h, big, sizeof big, &n, 0) && n == sizeof big, 59);
    SetFilePointerEx(h, 0, &pos, FILE_BEGIN);
    static char back[sizeof big];
    check(ReadFile(h, back, sizeof back, &n, 0) && n == sizeof back && same(back, big, sizeof big), 60);
    CloseHandle(h);
    DeleteFileW(W("C:\\data\\big.bin"));

    ExitProcess(first_failed);
    return 0xFFFF;
}
