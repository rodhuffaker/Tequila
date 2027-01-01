/* PE32 (32-bit) fixture for tequila-loader32's GetThreadPriority/
 * SetThreadPriority and SwitchToThread bindings. GetThreadPriority/
 * SetThreadPriority: the default priority is THREAD_PRIORITY_NORMAL
 * (0) for our own pseudo thread handle, setting and getting round-
 * trips a new value, and any other handle fails (GetThreadPriority
 * returning the real THREAD_PRIORITY_ERROR_RETURN sentinel,
 * SetThreadPriority returning failure) - this loader tracks no other
 * real thread. SwitchToThread always honestly reports it yielded to
 * nothing (there is never another guest thread here to yield to).
 * Returns one of several distinct sentinels naming exactly which
 * step failed, or 0x600DF00D if every step succeeded. */

__declspec(dllimport) void *__stdcall GetCurrentThread(void);
__declspec(dllimport) int __stdcall GetThreadPriority(void *hThread);
__declspec(dllimport) int __stdcall SetThreadPriority(void *hThread, int nPriority);
__declspec(dllimport) int __stdcall SwitchToThread(void);

#define THREAD_PRIORITY_NORMAL 0
#define THREAD_PRIORITY_HIGHEST 2
#define THREAD_PRIORITY_ERROR_RETURN 0x7FFFFFFF

unsigned entry(void) {
    void *self = GetCurrentThread();

    if (GetThreadPriority(self) != THREAD_PRIORITY_NORMAL) return 0xDEAD0001;

    if (!SetThreadPriority(self, THREAD_PRIORITY_HIGHEST)) return 0xDEAD0002;
    if (GetThreadPriority(self) != THREAD_PRIORITY_HIGHEST) return 0xDEAD0003;

    if ((unsigned)GetThreadPriority((void *)0x1234) != THREAD_PRIORITY_ERROR_RETURN) return 0xDEAD0004;
    if (SetThreadPriority((void *)0x1234, THREAD_PRIORITY_NORMAL)) return 0xDEAD0005;

    if (SwitchToThread() != 0) return 0xDEAD0006;

    return 0x600DF00D;
}
