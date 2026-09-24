/* Hardware faults become exceptions a handler can catch: an access
 * violation (with what was attempted and where), an integer divide by zero,
 * and an int3 that execution continues after. Returns 0 if every check
 * passes, else 1 + the line of the first that failed. Hand-written scope
 * tables, as in entry_seh.c. */
#include <windows.h>

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)

#define TRY(id, filter) \
    __asm__ volatile(".l_start" #id ":\n" \
                     ".seh_handler __C_specific_handler, @except\n" \
                     ".seh_handlerdata\n" \
                     ".long 1\n" \
                     ".rva .l_start" #id ", .l_end" #id ", " #filter ", .l_end" #id "\n" \
                     ".text" ::: "memory")
#define END_TRY(id) __asm__ volatile("nop\n.l_end" #id ": nop" ::: "memory")

static volatile DWORD g_code;
static volatile ULONG_PTR g_info0, g_info1;
static volatile int g_after, g_zero;

LONG catch_it(EXCEPTION_POINTERS *p, void *frame) {
    (void)frame;
    g_code = p->ExceptionRecord->ExceptionCode;
    g_info0 = p->ExceptionRecord->ExceptionInformation[0];
    g_info1 = p->ExceptionRecord->ExceptionInformation[1];
    return EXCEPTION_EXECUTE_HANDLER;
}
LONG go_on(EXCEPTION_POINTERS *p, void *frame) {
    (void)frame;
    g_code = p->ExceptionRecord->ExceptionCode;
    return EXCEPTION_CONTINUE_EXECUTION;
}

__attribute__((noinline)) static int write_null(void) {
    volatile int where = 0;
    TRY(1, catch_it);
    *(volatile int *)0x10 = 5;
    g_after = 1;
    where = 1;
    END_TRY(1);
    return where;
}
__attribute__((noinline)) static int read_wild(void) {
    volatile int where = 0;
    TRY(2, catch_it);
    volatile int x = *(volatile int *)0x2000;
    g_after = x + 1;
    where = 1;
    END_TRY(2);
    return where;
}
__attribute__((noinline)) static int divide(void) {
    volatile int where = 0;
    TRY(3, catch_it);
    volatile int q = 100 / g_zero;
    g_after = q + 1;
    where = 1;
    END_TRY(3);
    return where;
}
__attribute__((noinline)) static int breakpoint(void) {
    volatile int where = 0;
    TRY(4, go_on);
    __asm__ volatile("int3" ::: "memory");
    where = 1; /* execution continues after the int3 */
    END_TRY(4);
    return where;
}

__attribute__((noinline)) static int call_null(void) {
    volatile int where = 0;
    TRY(5, catch_it);
    ((void (*)(void))0)();
    g_after = 5;
    where = 1;
    END_TRY(5);
    return where;
}

/* Each frame takes 4 KB of the stack, so it runs into the guard page. */
__attribute__((noinline)) static int recurse(int n) {
    volatile char pad[4096];
    pad[0] = (char)n;
    pad[4095] = (char)n;
    return recurse(n + 1) + pad[0] + pad[4095];
}
__attribute__((noinline)) static int overflow(void) {
    volatile int where = 0;
    TRY(6, catch_it);
    where = recurse(0);
    END_TRY(6);
    return where;
}

unsigned entry(void) {
    CHECK(write_null() == 0);
    CHECK(g_after == 0);
    CHECK(g_code == 0xC0000005);
    CHECK(g_info0 == 1 && g_info1 == 0x10);        /* a write, to 0x10 */

    CHECK(read_wild() == 0);
    CHECK(g_code == 0xC0000005);
    CHECK(g_info0 == 0 && g_info1 == 0x2000);      /* a read, of 0x2000 */

    g_zero = 0;
    CHECK(divide() == 0);
    CHECK(g_code == 0xC0000094);                   /* STATUS_INTEGER_DIVIDE_BY_ZERO */

    CHECK(breakpoint() == 1);
    CHECK(g_code == 0x80000003);

    g_after = 0;
    CHECK(call_null() == 0);                       /* the caller's frame handles it */
    CHECK(g_after == 0);
    CHECK(g_code == 0xC0000005);
    CHECK(g_info0 == 8 && g_info1 == 0);           /* an execute, of address 0 */

    CHECK(overflow() == 0);                        /* the stack ran out; it is handled */
    CHECK(g_code == 0xC00000FD);                   /* STATUS_STACK_OVERFLOW */
    CHECK(write_null() == 0);                      /* and the program carries on normally */
    return 0;
}
