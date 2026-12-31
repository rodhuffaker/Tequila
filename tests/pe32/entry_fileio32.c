/* PE32 (32-bit) fixture for tequila-loader32's CreateFileA/ReadFile/
 * CloseHandle bindings, plus WriteFile generalized to accept a real
 * file handle (not just stdout/stderr) - completing the open/write/
 * read/close cycle through one real file. Writes a known message to
 * a real path, closes it, reopens it for reading, reads it back, and
 * checks every byte round-tripped - returning distinct 0xDEAD000N
 * sentinels naming exactly which step failed, or 0x600DF00D if every
 * step succeeded.
 *
 * The path is fixed (not derived from the real process id, which
 * would need sprintf-style formatting this freestanding fixture does
 * not have the CRT to do) - the same "real effects are fine, this is
 * testing real behavior" choice entry_writefile32.c already makes by
 * writing to the real OS stdout; tequila-loader32's own tests already
 * serialize through TEST_SERIAL, so nothing else in that same test
 * binary can run this fixture concurrently with itself. */
__declspec(dllimport) void *__stdcall CreateFileA(
    const char *lpFileName,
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

#define GENERIC_READ 0x80000000
#define GENERIC_WRITE 0x40000000
#define CREATE_ALWAYS 2
#define OPEN_EXISTING 3
#define INVALID_HANDLE_VALUE ((void *)-1)

static const char path[] = "/tmp/tequila_entry_fileio32_test.bin";
static const char message[] = "roundtrip";

unsigned entry(void) {
    void *out = CreateFileA(path, GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    if (out == INVALID_HANDLE_VALUE) {
        return 0xDEAD0001;
    }
    unsigned long written = 0;
    int write_ok = WriteFile(out, message, sizeof(message) - 1, &written, 0);
    CloseHandle(out);
    if (!write_ok || written != sizeof(message) - 1) {
        return 0xDEAD0002;
    }

    void *in = CreateFileA(path, GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0);
    if (in == INVALID_HANDLE_VALUE) {
        return 0xDEAD0003;
    }
    char buf[32] = {0};
    unsigned long read_count = 0;
    int read_ok = ReadFile(in, buf, sizeof(buf), &read_count, 0);
    CloseHandle(in);
    if (!read_ok) {
        return 0xDEAD0004;
    }

    if (read_count != sizeof(message) - 1) {
        return 0xDEAD0005;
    }
    for (unsigned i = 0; i < sizeof(message) - 1; i++) {
        if (buf[i] != message[i]) {
            return 0xDEAD0006;
        }
    }
    return 0x600DF00D;
}
