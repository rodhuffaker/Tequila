/* PE32 (32-bit) fixture for tequila-loader32's HeapCreate/HeapDestroy
 * and GetExitCodeProcess bindings. HeapCreate/HeapDestroy: a fresh
 * heap's own handle differs from GetProcessHeap's fixed value,
 * destroying it succeeds, destroying it again fails (real Windows:
 * ERROR_INVALID_HANDLE on a genuine double-destroy), and destroying
 * the process heap itself fails too (real, documented Windows
 * behavior, confirmed against Wine's own RtlDestroyHeap call).
 * GetExitCodeProcess: querying our own still-running process reports
 * STILL_ACTIVE, and querying any other handle honestly fails (this
 * loader tracks no other real process). Returns one of several
 * distinct sentinels naming exactly which step failed, or
 * 0x600DF00D if every step succeeded. */

__declspec(dllimport) void *__stdcall GetProcessHeap(void);
__declspec(dllimport) void *__stdcall HeapCreate(
    unsigned long flOptions, unsigned long dwInitialSize, unsigned long dwMaximumSize);
__declspec(dllimport) int __stdcall HeapDestroy(void *hHeap);
__declspec(dllimport) void *__stdcall GetCurrentProcess(void);
__declspec(dllimport) int __stdcall GetExitCodeProcess(void *hProcess, unsigned long *lpExitCode);

#define STILL_ACTIVE 259

unsigned entry(void) {
    void *process_heap = GetProcessHeap();

    void *heap = HeapCreate(0, 0, 0);
    if (!heap) return 0xDEAD0001;
    if (heap == process_heap) return 0xDEAD0002;

    if (!HeapDestroy(heap)) return 0xDEAD0003;
    if (HeapDestroy(heap)) return 0xDEAD0004; /* double-destroy must fail. */
    if (HeapDestroy(process_heap)) return 0xDEAD0005; /* process heap must refuse. */

    void *self = GetCurrentProcess();
    unsigned long exit_code = 0xFFFFFFFF;
    if (!GetExitCodeProcess(self, &exit_code)) return 0xDEAD0006;
    if (exit_code != STILL_ACTIVE) return 0xDEAD0007;

    if (GetExitCodeProcess((void *)0x1234, &exit_code)) return 0xDEAD0008;

    return 0x600DF00D;
}
