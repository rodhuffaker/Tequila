/* PE32 (32-bit) fixture for tequila-loader32's real RtlUnwind binding:
 * installs two real EXCEPTION_REGISTRATION_RECORDs on fs:[0] (the same
 * real push-based mechanism entry_seh32.s uses), then calls the real
 * KERNEL32.dll RtlUnwind import with TargetFrame = the *second* (lower)
 * frame's own record address - asking to unwind exactly the first
 * (head) frame's handler, and no further - with ReturnValue = a
 * sentinel this checks comes back in EAX once RtlUnwind's own call
 * "returns" (real x86 RtlUnwind resumes at its own call site, never
 * jumping anywhere else itself - confirmed from Wine's own
 * dlls/ntdll/signal_i386.c, not assumed).
 *
 * handler1 (the chain's head, the one frame this unwinds) only sets
 * `marker1` if its own real EXCEPTION_RECORD->ExceptionFlags actually
 * has EXCEPTION_UNWINDING (0x2) set - proving this loader's own
 * RtlUnwind binding built a real one, not a zeroed/default record -
 * then declines (ExceptionContinueSearch, 1), same real convention
 * entry_seh32.s's own handler1 already uses.
 *
 * handler2 (TargetFrame itself) must never run at all: real RtlUnwind
 * unwinds everything *before* TargetFrame, never TargetFrame's own
 * handler, the same real semantics as pEndFrame. If it ever ran,
 * `marker2` would prove this binding unwound one frame too many.
 *
 * Everything that installs, calls through, and unwinds these frames is
 * one atomic inline-asm block, not ordinary C statements around it:
 * this loader has no real compiler-level SEH support to keep the
 * compiler's own idea of ESP in step with frames installed by hand
 * (the same reason entry_seh32.s is hand-assembled outright) - the
 * block just restores ESP to exactly where it found it by the time it
 * ends, so the C compiler's own code around it is none the wiser. */

__declspec(dllimport) unsigned __stdcall RtlUnwind(
    void *target_frame, void *target_ip, void *exception_record, unsigned int return_value);

static volatile unsigned marker1 = 0;
static volatile unsigned marker2 = 0;

static int __cdecl handler1(void *rec, void *frame, void *context, void *dispatch) {
    (void)frame;
    (void)context;
    (void)dispatch;
    unsigned flags = *((unsigned *)rec + 1);
    if (flags & 0x2) {
        marker1 = 0xCAFEF00D;
    }
    return 1; /* ExceptionContinueSearch */
}

static int __cdecl handler2(void *rec, void *frame, void *context, void *dispatch) {
    (void)rec;
    (void)frame;
    (void)context;
    (void)dispatch;
    marker2 = 0xBAADF00D;
    return 1;
}

unsigned entry(void) {
    unsigned got_return_value = 0;
    unsigned fs0_after = 0;
    unsigned frame2_addr = 0;

    __asm__ volatile(
        "push %[h2]\n\t"
        "push %%fs:0\n\t"
        "mov %%esp, %%fs:0\n\t"
        "mov %%esp, %%ebx\n\t"

        "push %[h1]\n\t"
        "push %%fs:0\n\t"
        "mov %%esp, %%fs:0\n\t"

        "push $0x5EED5EED\n\t"
        "push $0\n\t"
        "push $0\n\t"
        "push %%ebx\n\t"
        "call *__imp__RtlUnwind@16\n\t"

        "mov %%eax, %[got]\n\t"
        "mov %%fs:0, %%eax\n\t"
        "mov %%eax, %[fs0after]\n\t"
        "mov %%ebx, %[frame2out]\n\t"

        "add $16, %%esp\n\t"
        : [got] "=&r"(got_return_value), [fs0after] "=&r"(fs0_after), [frame2out] "=&r"(frame2_addr)
        : [h1] "r"(handler1), [h2] "r"(handler2)
        : "ebx", "memory", "cc");

    if (marker2 != 0) {
        return 0xDEAD0001; /* handler2 (TargetFrame itself) must never run */
    }
    if (marker1 != 0xCAFEF00D) {
        return 0xDEAD0002; /* handler1 must run with EXCEPTION_UNWINDING set */
    }
    if (got_return_value != 0x5EED5EED) {
        return 0xDEAD0003; /* ReturnValue must come back in EAX unchanged */
    }
    if (fs0_after != frame2_addr) {
        return 0xDEAD0004; /* frame1 must be unlinked; fs:[0] == frame2's own record */
    }
    return 0x600DF00D;
}
