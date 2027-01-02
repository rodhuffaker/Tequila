/* PE32 (32-bit) fixture for tequila-loader32's RaiseException
 * (KERNEL32.dll) binding: installs two real
 * EXCEPTION_REGISTRATION_RECORDs on fs:[0] (the same real mechanism
 * entry_seh32.s/entry_rtlunwind32.c already use), then calls the real
 * KERNEL32.dll RaiseException import with a made-up exception code and
 * two real ExceptionInformation arguments.
 *
 * handler1 (the chain's head, installed last - walked first)
 * unconditionally returns ExceptionContinueSearch (1): "not mine" -
 * proves the walk continues past a decline rather than stopping there.
 *
 * handler2 (installed first, walked second and last) inspects its own
 * real ExceptionRecord*: ExceptionCode, ExceptionFlags,
 * NumberParameters, and both ExceptionInformation entries must all
 * match exactly what RaiseException was called with, or it deliberately
 * faults (a null-pointer write) - a visibly different, unmistakable
 * result (load_and_run's own Err(GuestFault(..)), not the guest's own
 * 0x600DF00D/0xDEAD000N convention) a test can tell apart from the
 * correct one, the same technique entry_seh32.s's own doc already
 * establishes. With correct data, it also declines - reaching the real
 * end of chain, which this binding treats as unhandled: the whole
 * excursion ends there (GateOutcome::Exit), so entry()'s own "return
 * 0x600DF00D" below is never actually reached; the real exception code
 * itself comes back as load_and_run's own overall result instead. */

__declspec(dllimport) void __stdcall RaiseException(
    unsigned code, unsigned flags, unsigned num_args, const unsigned *args);

#define MY_CODE 0x20000042
#define MY_FLAGS 0
#define MY_ARG0 0x11112222
#define MY_ARG1 0x33334444

static int __cdecl handler1(void *rec, void *frame, void *context, void *dispatch) {
    (void)rec;
    (void)frame;
    (void)context;
    (void)dispatch;
    return 1; /* ExceptionContinueSearch: "not mine". */
}

static int __cdecl handler2(void *rec_void, void *frame, void *context, void *dispatch) {
    (void)frame;
    (void)context;
    (void)dispatch;
    unsigned *rec = (unsigned *)rec_void;
    if (rec[0] != MY_CODE || rec[1] != MY_FLAGS || rec[4] != 2 || rec[5] != MY_ARG0 ||
        rec[6] != MY_ARG1) {
        *(volatile unsigned *)0 = 0xBAD; /* deliberate fault: wrong/missing real data. */
    }
    return 1; /* ExceptionContinueSearch - still declines. */
}

unsigned entry(void) {
    unsigned args[2] = {MY_ARG0, MY_ARG1};

    __asm__ volatile(
        "push %[h2]\n\t"
        "push %%fs:0\n\t"
        "mov %%esp, %%fs:0\n\t"

        "push %[h1]\n\t"
        "push %%fs:0\n\t"
        "mov %%esp, %%fs:0\n\t"

        "push %[argsptr]\n\t"
        "push $2\n\t"
        "push %[flags]\n\t"
        "push %[code]\n\t"
        "call *__imp__RaiseException@16\n\t"
        :
        : [h1] "r"(handler1), [h2] "r"(handler2), [argsptr] "r"(args), [flags] "i"(MY_FLAGS),
          [code] "i"(MY_CODE)
        : "memory", "cc");

    /* Never reached: RaiseException here is always unhandled (both
     * handlers decline), ending the whole excursion before this runs. */
    return 0x600DF00D;
}
