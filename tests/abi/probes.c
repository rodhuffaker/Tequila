/*
 * Win64 ABI probe functions, compiled by MinGW-w64 (an independent Windows
 * x86-64 compiler) and exercised by tequila-abi's trampoline tests.
 *
 * Every function is self-contained: no imports, no globals, no floating
 * point constants, so the compiled .text needs no relocations and can be
 * copied into executable memory and called as-is. Arguments are weighted
 * in the results so that a swapped or dropped argument changes the answer.
 *
 * Rebuild with tools/build-abi-probes.sh.
 */
#include <stdarg.h>
#include <stdint.h>

#define PROBE __attribute__((noinline, used))

/* Floating-point literals would be emitted into .rdata and referenced via
 * relocated RIP-relative loads. Building weights from a volatile integer
 * keeps the compiler from materializing (or folding to) such a constant. */
static inline __attribute__((always_inline)) double w(int64_t weight) {
    volatile int64_t v = weight;
    return (double)v;
}

/* Four register arguments (RCX, RDX, R8, R9). */
PROBE int64_t probe_add4(int64_t a, int64_t b, int64_t c, int64_t d) {
    return a + b * 10 + c * 100 + d * 1000;
}

/* Arguments 5..8 arrive on the stack, above the 32-byte shadow space. */
PROBE int64_t probe_sum8(int64_t a, int64_t b, int64_t c, int64_t d,
                         int64_t e, int64_t f, int64_t g, int64_t h) {
    return a + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + h * 8;
}

/* Odd stack-argument count (one slot beyond the register args). */
PROBE int64_t probe_sum5(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e) {
    return a + b * 2 + c * 3 + d * 4 + e * 5;
}

/* Twelve arguments: eight on the stack. */
PROBE int64_t probe_sum12(int64_t a, int64_t b, int64_t c, int64_t d,
                          int64_t e, int64_t f, int64_t g, int64_t h,
                          int64_t i, int64_t j, int64_t k, int64_t l) {
    return a + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + h * 8 +
           i * 9 + j * 10 + k * 11 + l * 12;
}

/* Integer and floating-point arguments share positional slots: a -> XMM0,
 * b -> XMM1, c -> R8, d -> XMM3. */
PROBE double probe_mixed(double a, float b, int64_t c, double d) {
    return a + (double)b * w(10) + (double)c * w(100) + d * w(1000);
}

PROBE float probe_f32_scale(float x, int64_t n) {
    return x * (float)n;
}

/* Eight doubles: four in XMM0-3, four on the stack. */
PROBE double probe_sum_doubles8(double a, double b, double c, double d,
                                double e, double f, double g, double h) {
    return a + b * w(2) + c * w(3) + d * w(4) + e * w(5) + f * w(6) + g * w(7) + h * w(8);
}

/* Returns the low nibble of the frame address. A conforming caller has RSP
 * 16-byte aligned at the CALL, so after the return address and a saved RBP
 * this is always 0. */
PROBE __attribute__((optimize("no-omit-frame-pointer")))
uint64_t probe_frame_misalignment(void) {
    return (uint64_t)__builtin_frame_address(0) & 0xf;
}

/* Structs of size 1/2/4/8 travel by value in one integer slot. */
struct pair32 { int32_t lo; int32_t hi; };

PROBE int64_t probe_pair_by_value(struct pair32 p) {
    return (int64_t)p.lo * 1000 + p.hi;
}

/* Larger structs are passed as a pointer to a caller-made copy, and
 * returned through a hidden first argument (RCX) that is also returned in
 * RAX; the visible arguments shift right by one slot. */
struct big { int64_t a, b, c; };

PROBE int64_t probe_big_by_pointer(struct big s) {
    return s.a + s.b * 10 + s.c * 100;
}

PROBE struct big probe_make_big(int64_t a, int64_t b) {
    struct big r = { a, b, a + b };
    return r;
}

/* Calls back into a Win64 function pointer supplied by the caller. */
typedef int64_t (*callback_fn)(int64_t);

PROBE int64_t probe_call_callback(callback_fn cb, int64_t x) {
    return cb(x) + 1;
}

/* Win64 varargs: floating-point variadic arguments are also duplicated
 * into the integer register / home slot for that position. */
PROBE double probe_vsum(int64_t n, ...) {
    va_list ap;
    va_start(ap, n);
    double total = 0;
    for (int64_t i = 0; i < n; i++) total += va_arg(ap, double);
    va_end(ap);
    return total;
}

/* Integer varargs. */
PROBE int64_t probe_visum(int64_t n, ...) {
    va_list ap;
    va_start(ap, n);
    int64_t total = 0;
    for (int64_t i = 0; i < n; i++) total += va_arg(ap, int64_t) * (i + 1);
    va_end(ap);
    return total;
}

/* Returns the frame address, so a test can tell which stack it ran on. */
PROBE __attribute__((optimize("no-omit-frame-pointer")))
uint64_t probe_frame_address(void) {
    return (uint64_t)__builtin_frame_address(0);
}
