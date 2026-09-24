/* Stack unwinding and RtlRestoreContext, on this compiler's own unwind
 * tables: capture a context, walk back through its callers with
 * RtlLookupFunctionEntry and RtlVirtualUnwind, and jump back with
 * RtlRestoreContext. Returns 0 if every check passes, else 1 + the line of
 * the first that failed. */
#include <windows.h>

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)

/* The functions are noinline and use enough stack to have real frames. */
static volatile int g_sink;

__attribute__((noinline)) static int leafish(PCONTEXT out, DWORD64 *rips, int max) {
    volatile char pad[64];
    pad[0] = 1;
    g_sink = pad[0];
    RtlCaptureContext(out);
    /* Walk: unwind out, then its caller, ... until no unwind information. */
    CONTEXT walk = *out;
    int n = 0;
    while (n < max) {
        DWORD64 base;
        PRUNTIME_FUNCTION f = RtlLookupFunctionEntry(walk.Rip, &base, 0);
        if (!f) break;
        PVOID data; DWORD64 frame;
        RtlVirtualUnwind(0, base, walk.Rip, f, &walk, &data, &frame, 0);
        rips[n++] = walk.Rip;
    }
    return n;
}

__attribute__((noinline)) static int middle(PCONTEXT out, DWORD64 *rips, int max) {
    volatile char pad[200];
    pad[0] = 2;
    g_sink = pad[0];
    return leafish(out, rips, max) + g_sink * 0;
}

static int in_function(DWORD64 rip, void *fn) {
    DWORD64 base;
    PRUNTIME_FUNCTION f = RtlLookupFunctionEntry(rip, &base, 0);
    return f && base + f->BeginAddress == (DWORD64)fn;
}

unsigned entry(void) {
    CONTEXT ctx;
    DWORD64 rips[8];
    int n = middle(&ctx, rips, 8);
    CHECK(n >= 2);
    CHECK(in_function(rips[0], middle));   /* leafish's caller */
    CHECK(in_function(rips[1], entry));    /* and its caller */
    /* Past the entry point is the host: no unwind information, the walk ends. */

    /* The captured context says where it was taken. */
    CHECK(ctx.Rip != 0 && ctx.Rsp != 0);

    /* RtlRestoreContext: jump back to just after the capture, three times. */
    CONTEXT again;
    volatile int count = 0;
    RtlCaptureContext(&again);
    count++;
    if (count < 3) RtlRestoreContext(&again, 0);
    CHECK(count == 3);

    /* Lookups fail cleanly for addresses with no unwind information. */
    DWORD64 base = 1;
    CHECK(RtlLookupFunctionEntry(0x1000, &base, 0) == 0 && base == 0);
    return 0;
}
