/*
 * Calls ExitProcess from several frames deep, having already used
 * callee-saved registers and written a marker; then would return and write
 * a second marker. The tests check the first marker is set, the second never
 * is (the guest was abandoned, not resumed), and the exit code is
 * ExitProcess's argument, not the entry point's return value.
 *
 * Markers live in .probe, which the tests find by section name.
 */
#include <stdint.h>

__declspec(dllimport) void __stdcall ExitProcess(unsigned code);

__attribute__((section(".probe"))) volatile uint64_t markers[2] = { 0, 0 };

static __attribute__((noinline)) void deep(unsigned depth, unsigned code) {
    volatile unsigned pad[4];
    pad[0] = depth;
    if (depth == 0) {
        markers[0] = 1;
        ExitProcess(code);
        markers[1] = 2;
    } else {
        deep(depth - 1, code + pad[0] - depth);
    }
}

unsigned entry(void) {
    deep(5, 42);
    markers[1] = 3;
    return 7;
}
