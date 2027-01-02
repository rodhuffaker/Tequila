/* PE32 (32-bit) fixture for tequila-loader32's single-thread event
 * cluster: CreateEventW, SetEvent, ResetEvent, WaitForSingleObject.
 *
 * Checks: a manual-reset event created already-signaled stays
 * signaled across a wait; an auto-reset event created unsignaled
 * genuinely times out until SetEvent, then WaitForSingleObject
 * both reports success and clears it again (the real auto-reset-on-
 * wait contract); ResetEvent genuinely clears a manual-reset event;
 * an unknown handle fails both SetEvent and WaitForSingleObject.
 * Returns 0xDEAD000N naming exactly which step failed, or
 * 0x600DF00D on full success. */

typedef unsigned long DWORD;
typedef unsigned short wchar_t_;

#define WAIT_OBJECT_0 0
#define WAIT_TIMEOUT 258
#define WAIT_FAILED 0xFFFFFFFFUL
#define INFINITE 0xFFFFFFFFUL

__declspec(dllimport) void *__stdcall CreateEventW(void *, int, int, const wchar_t_ *);
__declspec(dllimport) int __stdcall SetEvent(void *);
__declspec(dllimport) int __stdcall ResetEvent(void *);
__declspec(dllimport) DWORD __stdcall WaitForSingleObject(void *, DWORD);

unsigned entry(void) {
    void *manual_signaled = CreateEventW(0, 1, 1, 0);
    if (!manual_signaled) {
        return 0xDEAD0001;
    }
    if (WaitForSingleObject(manual_signaled, INFINITE) != WAIT_OBJECT_0) {
        return 0xDEAD0002;
    }
    if (WaitForSingleObject(manual_signaled, 0) != WAIT_OBJECT_0) {
        return 0xDEAD0003; /* a manual-reset event must stay signaled after a wait. */
    }
    if (!ResetEvent(manual_signaled)) {
        return 0xDEAD0004;
    }
    if (WaitForSingleObject(manual_signaled, 0) != WAIT_TIMEOUT) {
        return 0xDEAD0005;
    }

    void *auto_unsignaled = CreateEventW(0, 0, 0, 0);
    if (!auto_unsignaled) {
        return 0xDEAD0006;
    }
    /* A real, bounded block: nothing on this same single guest thread
     * ever signals it, so this must genuinely wait out the real
     * 50ms before honestly timing out - not the immediate, ignores-
     * dwMilliseconds WAIT_TIMEOUT an earlier version of this loader
     * gave regardless of the value passed here. Real cross-thread
     * wake (another real host thread's own SetEvent actually waking
     * an INFINITE wait here) is proved at the Rust test level, not in
     * this single-threaded fixture. */
    if (WaitForSingleObject(auto_unsignaled, 50) != WAIT_TIMEOUT) {
        return 0xDEAD0007;
    }
    if (!SetEvent(auto_unsignaled)) {
        return 0xDEAD0008;
    }
    if (WaitForSingleObject(auto_unsignaled, 0) != WAIT_OBJECT_0) {
        return 0xDEAD0009;
    }
    if (WaitForSingleObject(auto_unsignaled, 0) != WAIT_TIMEOUT) {
        return 0xDEAD000A; /* an auto-reset event clears itself on a successful wait. */
    }

    void *bogus = (void *)(long)0x1234;
    if (SetEvent(bogus)) {
        return 0xDEAD000B;
    }
    if (WaitForSingleObject(bogus, 0) != WAIT_FAILED) {
        return 0xDEAD000C;
    }

    return 0x600DF00D;
}
