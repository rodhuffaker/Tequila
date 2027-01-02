/* PE32 (32-bit) fixture for tequila-loader32's CreateDirectoryW/
 * RemoveDirectoryW/DeleteFileW/SetEndOfFile bindings. Checks: a
 * directory is genuinely created (GetFileAttributesW sees it as
 * FILE_ATTRIBUTE_DIRECTORY) and creating the same one again fails
 * (real CreateDirectoryW's own "already exists" rejection);
 * RemoveDirectoryW on a plain file fails, then genuinely removes the
 * directory, after which GetFileAttributesW sees neither;
 * SetEndOfFile truncates a file to its handle's own current position
 * (not a separate length), confirmed both by shrinking after writing
 * past the intended end and by extending past what was written; and
 * DeleteFileW on a directory fails, then genuinely removes a real
 * file, after which GetFileAttributesW sees nothing there either.
 * Returns one of several distinct 0xDEAD000N sentinels naming exactly
 * which step failed, or 0x600DF00D if every step succeeded.
 *
 * Paths are fixed, narrow `char` literals widened by hand at runtime
 * (this freestanding fixture has no CRT to do it for us) - the same
 * choice entry_fileio_w32.c already makes; tequila-loader32's own
 * tests already serialize through TEST_SERIAL. */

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
__declspec(dllimport) int __stdcall SetFilePointerEx(
    void *hFile, long long liDistanceToMove, long long *lpNewFilePointer, unsigned long dwMoveMethod);
__declspec(dllimport) int __stdcall SetEndOfFile(void *hFile);
__declspec(dllimport) unsigned long __stdcall GetFileAttributesW(const wchar_t_ *lpFileName);
__declspec(dllimport) int __stdcall CreateDirectoryW(const wchar_t_ *lpPathName, void *lpSecurityAttributes);
__declspec(dllimport) int __stdcall RemoveDirectoryW(const wchar_t_ *lpPathName);
__declspec(dllimport) int __stdcall DeleteFileW(const wchar_t_ *lpFileName);

#define GENERIC_READ 0x80000000
#define GENERIC_WRITE 0x40000000
#define CREATE_ALWAYS 2
#define OPEN_EXISTING 3
#define INVALID_HANDLE_VALUE ((void *)-1)
#define FILE_BEGIN 0
#define FILE_ATTRIBUTE_DIRECTORY 0x10
#define FILE_ATTRIBUTE_NORMAL 0x80
#define INVALID_FILE_ATTRIBUTES 0xFFFFFFFFUL

static void widen(const char *narrow, wchar_t_ *wide) {
    do {
        *wide++ = (wchar_t_)(unsigned char)*narrow;
    } while (*narrow++);
}

static const char dir_narrow[] = "/tmp/tequila_entry_filesys_w32_test_dir";
static const char file_narrow[] = "/tmp/tequila_entry_filesys_w32_test_dir/inner.bin";

unsigned entry(void) {
    wchar_t_ dir[64];
    widen(dir_narrow, dir);
    wchar_t_ file[64];
    widen(file_narrow, file);

    /* A clean slate: either path may be left over from a previous
     * failed run. */
    DeleteFileW(file);
    RemoveDirectoryW(dir);

    if (!CreateDirectoryW(dir, 0)) {
        return 0xDEAD0001;
    }
    if (GetFileAttributesW(dir) != FILE_ATTRIBUTE_DIRECTORY) {
        return 0xDEAD0002;
    }
    /* Real CreateDirectoryW's own "already exists" rejection. */
    if (CreateDirectoryW(dir, 0)) {
        return 0xDEAD0003;
    }

    void *h = CreateFileW(file, GENERIC_READ | GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    if (h == INVALID_HANDLE_VALUE) {
        return 0xDEAD0004;
    }
    static const char ten[] = "0123456789";
    unsigned long written = 0;
    if (!WriteFile(h, ten, 10, &written, 0) || written != 10) {
        CloseHandle(h);
        return 0xDEAD0005;
    }

    /* SetEndOfFile truncates to the handle's own CURRENT position, not
     * a separate length: seek to 4, then call it - the file should
     * shrink to 4 bytes, not stay at 10 or go to 0. */
    long long newpos = -1;
    if (!SetFilePointerEx(h, 4, &newpos, FILE_BEGIN) || newpos != 4) {
        CloseHandle(h);
        return 0xDEAD0006;
    }
    if (!SetEndOfFile(h)) {
        CloseHandle(h);
        return 0xDEAD0007;
    }
    /* Extending: seek past the real current end, call it again - the
     * file should grow to 8 bytes (the gap real Windows and real
     * ftruncate(2) both zero-fill). */
    if (!SetFilePointerEx(h, 8, &newpos, FILE_BEGIN) || newpos != 8) {
        CloseHandle(h);
        return 0xDEAD0008;
    }
    if (!SetEndOfFile(h)) {
        CloseHandle(h);
        return 0xDEAD0009;
    }
    if (!SetFilePointerEx(h, 0, &newpos, FILE_BEGIN)) {
        CloseHandle(h);
        return 0xDEAD000A;
    }
    char buf[16] = {0};
    unsigned long got = 0;
    if (!ReadFile(h, buf, sizeof(buf), &got, 0) || got != 8) {
        CloseHandle(h);
        return 0xDEAD000B;
    }
    for (int i = 0; i < 4; i++) {
        if (buf[i] != ten[i]) {
            CloseHandle(h);
            return 0xDEAD000C;
        }
    }
    for (int i = 4; i < 8; i++) {
        if (buf[i] != 0) {
            CloseHandle(h);
            return 0xDEAD000D;
        }
    }
    CloseHandle(h);

    /* A real, documented rejection: RemoveDirectoryW on a plain file. */
    if (RemoveDirectoryW(file)) {
        return 0xDEAD000E;
    }
    /* A real, documented rejection: DeleteFileW on a directory. */
    if (DeleteFileW(dir)) {
        return 0xDEAD000F;
    }

    if (!DeleteFileW(file)) {
        return 0xDEAD0010;
    }
    if (GetFileAttributesW(file) != INVALID_FILE_ATTRIBUTES) {
        return 0xDEAD0011;
    }
    if (!RemoveDirectoryW(dir)) {
        return 0xDEAD0012;
    }
    if (GetFileAttributesW(dir) != INVALID_FILE_ATTRIBUTES) {
        return 0xDEAD0013;
    }

    return 0x600DF00D;
}
