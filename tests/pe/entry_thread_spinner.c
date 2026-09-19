/*
 * A thread that computes without ever calling into Tequila, so nothing can
 * interrupt it, while the main thread returns. The runner must not unmap
 * what the spinner is executing: it reports the thread as abandoned. The
 * test releases the spinner through `flag` (in .probe) afterwards.
 */
#include <stdint.h>
typedef void *HANDLE;
typedef unsigned DWORD;

__declspec(dllimport) HANDLE __stdcall CreateThread(void *a, unsigned long long s, DWORD(__stdcall *f)(void *), void *p, DWORD flags, DWORD *id);
__declspec(dllimport) void __stdcall Sleep(DWORD ms);

/* flag[0]: the spinner has started. flag[1]: told to stop. */
__attribute__((section(".probe"))) volatile uint64_t flag[2] = { 0, 0 };

static DWORD __stdcall spinner(void *p) {
    (void)p;
    flag[0] = 1;
    while (!flag[1]) { /* no calls: uninterruptible by design */ }
    return 0;
}

unsigned entry(void) {
    CreateThread(0, 0, spinner, 0, 0, 0);
    Sleep(50);
    return 5;
}
