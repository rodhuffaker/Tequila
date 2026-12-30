/* PE32 (32-bit) fixture for tequila-loader32's first import pair that
 * touches guest memory from the handler side: GetStdHandle/WriteFile,
 * writing a real message to the real OS stdout. Returns the real
 * byte count WriteFile reported back through lpNumberOfBytesWritten,
 * not a value this fixture itself made up. */
__declspec(dllimport) void *__stdcall GetStdHandle(unsigned long nStdHandle);
__declspec(dllimport) int __stdcall WriteFile(
    void *hFile,
    const void *lpBuffer,
    unsigned long nNumberOfBytesToWrite,
    unsigned long *lpNumberOfBytesWritten,
    void *lpOverlapped);

#define STD_OUTPUT_HANDLE ((unsigned long)-11)

static const char message[] = "Hello from PE32\n";

unsigned entry(void) {
    void *out = GetStdHandle(STD_OUTPUT_HANDLE);
    unsigned long written = 0;
    WriteFile(out, message, sizeof(message) - 1, &written, 0);
    return written;
}
