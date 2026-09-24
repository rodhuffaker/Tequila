/* setjmp and longjmp: the setjmp returns again with the longjmp's value (1
 * for 0), from any depth of calls, with the registers it had. Returns 0 if
 * every check passes, else 1 + the line of the first that failed. */
typedef unsigned long long u64;

/* The C runtime's, as the headers declare them for this target. */
extern int __cdecl _setjmp(void *buffer, void *frame);
extern void __cdecl longjmp(void *buffer, int value) __attribute__((noreturn));

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)

static char g_buf[256] __attribute__((aligned(16)));
static volatile int g_depth_reached;

__attribute__((noinline)) static void deep(int n, int value) {
    g_depth_reached = n;
    if (n > 0) deep(n - 1, value);
    else longjmp(g_buf, value);
}

unsigned entry(void) {
    volatile int arrivals = 0;
    int r = _setjmp(g_buf, __builtin_frame_address(0));
    arrivals++;
    if (arrivals == 1) {
        CHECK(r == 0);                 /* the first return */
        deep(5, 7);
        return 1 + __LINE__;           /* not reached */
    }
    if (arrivals == 2) {
        CHECK(r == 7);                 /* longjmp's value */
        CHECK(g_depth_reached == 0);   /* it came from the bottom */
        deep(2, 0);
        return 1 + __LINE__;
    }
    CHECK(arrivals == 3);
    CHECK(r == 1);                     /* a value of 0 becomes 1 */
    return 0;
}
