/* Structured exception handling: RaiseException, C's language handler
 * (__C_specific_handler) with a scope table of our own, filters that handle,
 * decline or continue, an exception passing through frames that decline, and
 * a vectored handler. Returns 0 if every check passes, else 1 + the line of
 * the first that failed.
 *
 * mingw-w64's GCC has no __try, so the scope tables are written by hand, as
 * its own <excpt.h> does for __try1: one per function, .seh_handler naming
 * __C_specific_handler, then a table of (begin, end, filter, continue-at). */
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

static volatile int g_after_raise, g_filters, g_code_seen, g_order[4], g_vectored;
static volatile ULONG_PTR g_param_seen;

LONG catch_it(EXCEPTION_POINTERS *p, void *frame) {
    (void)frame;
    g_code_seen = p->ExceptionRecord->ExceptionCode;
    g_param_seen = p->ExceptionRecord->ExceptionInformation[0];
    g_order[g_filters++] = 1;
    return EXCEPTION_EXECUTE_HANDLER;
}
LONG decline(EXCEPTION_POINTERS *p, void *frame) {
    (void)p; (void)frame;
    g_order[g_filters++] = 2;
    return EXCEPTION_CONTINUE_SEARCH;
}
LONG resume_it(EXCEPTION_POINTERS *p, void *frame) {
    (void)p; (void)frame;
    g_order[g_filters++] = 3;
    return EXCEPTION_CONTINUE_EXECUTION;
}

/* A raise inside a handled region: the handler runs the filter, control
 * continues at the region's end, the rest of the region is skipped. */
__attribute__((noinline)) static int handled(void) {
    volatile int where = 0;
    TRY(1, catch_it);
    ULONG_PTR arg = 0x1234;
    RaiseException(0xE0000001, 0, 1, &arg);
    g_after_raise = 1;
    where = 1;
    END_TRY(1);
    return where;
}

/* The inner frame declines; the outer one handles. */
__attribute__((noinline)) static void inner_declines(void) {
    TRY(2, decline);
    RaiseException(0xE0000002, 0, 0, 0);
    g_after_raise = 2;
    END_TRY(2);
}
__attribute__((noinline)) static int outer_handles(void) {
    volatile int where = 0;
    TRY(3, catch_it);
    inner_declines();
    where = 1; /* not reached */
    END_TRY(3);
    return where;
}

/* A filter that says "continue execution": RaiseException returns. */
__attribute__((noinline)) static int continues(void) {
    volatile int where = 0;
    TRY(4, resume_it);
    RaiseException(0xE0000003, 0, 0, 0);
    where = 1;
    END_TRY(4);
    return where;
}

static LONG WINAPI vectored(EXCEPTION_POINTERS *p) {
    if (p->ExceptionRecord->ExceptionCode == 0xE0000004) {
        g_vectored++;
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

unsigned entry(void) {
    CHECK(handled() == 0);
    CHECK(g_after_raise == 0);                    /* skipped */
    CHECK(g_filters == 1 && g_order[0] == 1);
    CHECK((DWORD)g_code_seen == 0xE0000001);
    CHECK(g_param_seen == 0x1234);                /* the raise's arguments */

    g_filters = 0;
    CHECK(outer_handles() == 0);
    CHECK(g_after_raise == 0);
    CHECK(g_filters == 2 && g_order[0] == 2 && g_order[1] == 1);  /* inner first, then outer */
    CHECK((DWORD)g_code_seen == 0xE0000002);

    g_filters = 0;
    CHECK(continues() == 1);                      /* execution went on after the raise */
    CHECK(g_filters == 1 && g_order[0] == 3);

    PVOID cookie = AddVectoredExceptionHandler(1, vectored);
    CHECK(cookie != 0);
    RaiseException(0xE0000004, 0, 0, 0);          /* handled by the vectored one: returns */
    CHECK(g_vectored == 1);
    CHECK(RemoveVectoredExceptionHandler(cookie) != 0);
    return 0;
}
