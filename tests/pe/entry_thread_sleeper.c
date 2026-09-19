/*
 * The main thread returns while another thread is in a very long Sleep. The
 * process ends at once with the main thread's value: the sleeper is woken and
 * stopped, and nothing it would have done after sleeping happens.
 * `marker` is in .probe, which the tests read.
 */
#include <stdint.h>
typedef void *HANDLE;
typedef unsigned DWORD;

__declspec(dllimport) HANDLE __stdcall CreateThread(void *a, unsigned long long s, DWORD(__stdcall *f)(void *), void *p, DWORD flags, DWORD *id);
__declspec(dllimport) void __stdcall Sleep(DWORD ms);

__attribute__((section(".probe"))) volatile uint64_t marker[2] = { 0, 0 };

static DWORD __stdcall sleeper(void *p) {
    (void)p;
    marker[0] = 1;
    Sleep(600000);
    marker[1] = 2; /* must never happen */
    return 0;
}

unsigned entry(void) {
    CreateThread(0, 0, sleeper, 0, 0, 0);
    Sleep(50); /* let it start and reach its Sleep */
    return 9;
}
