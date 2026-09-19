/*
 * Exercises the guest stack. The entry point records its own frame address
 * in the .probe section (found by name by the tests), recurses, and then
 * touches both ends of a 32 KiB local array, which only works if the stack
 * is really that large and writable. Built with -mno-stack-arg-probe:
 * there is no CRT here to provide ___chkstk_ms.
 */
#include <stdint.h>

__attribute__((section(".probe"))) volatile uint64_t observed_frame = 0;

static __attribute__((noinline)) unsigned recurse(unsigned depth) {
    volatile unsigned pad[8];
    pad[0] = depth;
    return depth == 0 ? 0 : recurse(depth - 1) + pad[0];
}

__attribute__((optimize("no-omit-frame-pointer")))
unsigned entry(void) {
    observed_frame = (uint64_t)__builtin_frame_address(0);

    volatile unsigned char big[32 * 1024];
    big[0] = 0x5a;
    big[sizeof big - 1] = 0xa5;

    /* sum(0..=200) = 20100 */
    unsigned sum = recurse(200);
    return (big[0] == 0x5a && big[sizeof big - 1] == 0xa5) ? sum : 0xFFFFFFFFu;
}
