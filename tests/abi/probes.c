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

/*
 * Calls a no-argument Win64 function pointer with a distinct sentinel in
 * every callee-saved register, then returns a bitmask of the registers
 * that changed (bit 0-6: rsi rdi rbx r12 r13 r14 r15; bit 7-16: xmm6-xmm15).
 * A conforming callee, including any import stub, must return 0.
 */
__asm__(
    ".intel_syntax noprefix\n"
    ".text\n"
    ".globl probe_call_preserves\n"
    "probe_call_preserves:\n"
    "push rsi\n"
    "push rdi\n"
    "push rbx\n"
    "push r12\n"
    "push r13\n"
    "push r14\n"
    "push r15\n"
    "sub rsp, 192\n"
    "movaps xmmword ptr [rsp + 32], xmm6\n"
    "movaps xmmword ptr [rsp + 48], xmm7\n"
    "movaps xmmword ptr [rsp + 64], xmm8\n"
    "movaps xmmword ptr [rsp + 80], xmm9\n"
    "movaps xmmword ptr [rsp + 96], xmm10\n"
    "movaps xmmword ptr [rsp + 112], xmm11\n"
    "movaps xmmword ptr [rsp + 128], xmm12\n"
    "movaps xmmword ptr [rsp + 144], xmm13\n"
    "movaps xmmword ptr [rsp + 160], xmm14\n"
    "movaps xmmword ptr [rsp + 176], xmm15\n"
    "mov rax, rcx\n"
    "mov rsi, 0x1111111111111111\n"
    "mov rdi, 0x2222222222222222\n"
    "mov rbx, 0x3333333333333333\n"
    "mov r12, 0x4444444444444444\n"
    "mov r13, 0x5555555555555555\n"
    "mov r14, 0x6666666666666666\n"
    "mov r15, 0x7777777777777777\n"
    "mov r10, 0x8181818181818181\n"
    "movq xmm6, r10\n"
    "mov r10, 0x8484848484848484\n"
    "movq xmm7, r10\n"
    "mov r10, 0x8787878787878787\n"
    "movq xmm8, r10\n"
    "mov r10, 0x8a8a8a8a8a8a8a8a\n"
    "movq xmm9, r10\n"
    "mov r10, 0x8d8d8d8d8d8d8d8d\n"
    "movq xmm10, r10\n"
    "mov r10, 0x9090909090909090\n"
    "movq xmm11, r10\n"
    "mov r10, 0x9393939393939393\n"
    "movq xmm12, r10\n"
    "mov r10, 0x9696969696969696\n"
    "movq xmm13, r10\n"
    "mov r10, 0x9999999999999999\n"
    "movq xmm14, r10\n"
    "mov r10, 0x9c9c9c9c9c9c9c9c\n"
    "movq xmm15, r10\n"
    "call rax\n"
    "xor r11d, r11d\n"
    "mov rcx, 0x1111111111111111\n"
    "cmp rsi, rcx\n"
    "je .Lp0\n"
    "or r11, 1\n"
    ".Lp0:\n"
    "mov rcx, 0x2222222222222222\n"
    "cmp rdi, rcx\n"
    "je .Lp1\n"
    "or r11, 2\n"
    ".Lp1:\n"
    "mov rcx, 0x3333333333333333\n"
    "cmp rbx, rcx\n"
    "je .Lp2\n"
    "or r11, 4\n"
    ".Lp2:\n"
    "mov rcx, 0x4444444444444444\n"
    "cmp r12, rcx\n"
    "je .Lp3\n"
    "or r11, 8\n"
    ".Lp3:\n"
    "mov rcx, 0x5555555555555555\n"
    "cmp r13, rcx\n"
    "je .Lp4\n"
    "or r11, 16\n"
    ".Lp4:\n"
    "mov rcx, 0x6666666666666666\n"
    "cmp r14, rcx\n"
    "je .Lp5\n"
    "or r11, 32\n"
    ".Lp5:\n"
    "mov rcx, 0x7777777777777777\n"
    "cmp r15, rcx\n"
    "je .Lp6\n"
    "or r11, 64\n"
    ".Lp6:\n"
    "mov rcx, 0x8181818181818181\n"
    "movq rax, xmm6\n"
    "cmp rax, rcx\n"
    "je .Lx0\n"
    "or r11, 128\n"
    ".Lx0:\n"
    "mov rcx, 0x8484848484848484\n"
    "movq rax, xmm7\n"
    "cmp rax, rcx\n"
    "je .Lx1\n"
    "or r11, 256\n"
    ".Lx1:\n"
    "mov rcx, 0x8787878787878787\n"
    "movq rax, xmm8\n"
    "cmp rax, rcx\n"
    "je .Lx2\n"
    "or r11, 512\n"
    ".Lx2:\n"
    "mov rcx, 0x8a8a8a8a8a8a8a8a\n"
    "movq rax, xmm9\n"
    "cmp rax, rcx\n"
    "je .Lx3\n"
    "or r11, 1024\n"
    ".Lx3:\n"
    "mov rcx, 0x8d8d8d8d8d8d8d8d\n"
    "movq rax, xmm10\n"
    "cmp rax, rcx\n"
    "je .Lx4\n"
    "or r11, 2048\n"
    ".Lx4:\n"
    "mov rcx, 0x9090909090909090\n"
    "movq rax, xmm11\n"
    "cmp rax, rcx\n"
    "je .Lx5\n"
    "or r11, 4096\n"
    ".Lx5:\n"
    "mov rcx, 0x9393939393939393\n"
    "movq rax, xmm12\n"
    "cmp rax, rcx\n"
    "je .Lx6\n"
    "or r11, 8192\n"
    ".Lx6:\n"
    "mov rcx, 0x9696969696969696\n"
    "movq rax, xmm13\n"
    "cmp rax, rcx\n"
    "je .Lx7\n"
    "or r11, 16384\n"
    ".Lx7:\n"
    "mov rcx, 0x9999999999999999\n"
    "movq rax, xmm14\n"
    "cmp rax, rcx\n"
    "je .Lx8\n"
    "or r11, 32768\n"
    ".Lx8:\n"
    "mov rcx, 0x9c9c9c9c9c9c9c9c\n"
    "movq rax, xmm15\n"
    "cmp rax, rcx\n"
    "je .Lx9\n"
    "or r11, 65536\n"
    ".Lx9:\n"
    "mov rax, r11\n"
    "movaps xmm6, xmmword ptr [rsp + 32]\n"
    "movaps xmm7, xmmword ptr [rsp + 48]\n"
    "movaps xmm8, xmmword ptr [rsp + 64]\n"
    "movaps xmm9, xmmword ptr [rsp + 80]\n"
    "movaps xmm10, xmmword ptr [rsp + 96]\n"
    "movaps xmm11, xmmword ptr [rsp + 112]\n"
    "movaps xmm12, xmmword ptr [rsp + 128]\n"
    "movaps xmm13, xmmword ptr [rsp + 144]\n"
    "movaps xmm14, xmmword ptr [rsp + 160]\n"
    "movaps xmm15, xmmword ptr [rsp + 176]\n"
    "add rsp, 192\n"
    "pop r15\n"
    "pop r14\n"
    "pop r13\n"
    "pop r12\n"
    "pop rbx\n"
    "pop rdi\n"
    "pop rsi\n"
    "ret\n"
    ".att_syntax prefix\n"
);
