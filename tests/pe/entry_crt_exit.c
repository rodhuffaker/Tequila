/* `_onexit`, `_cexit` and `signal`: the CRT startup/teardown hooks a normal
 * (non-freestanding) MinGW C++ program's `mainCRTStartup` calls, found while
 * running one under Tequila for the first time. `_onexit`'s functions run in
 * reverse of registration when `_cexit` runs the chain (mainCRTStartup's own
 * order: `_cexit` after `main` returns, before it calls `ExitProcess`
 * itself); `signal` is accepted and remembered, never invoked (nothing
 * delivers a C signal to guest code). Returns 0 if every check passes, else
 * 1 + the line of the first that failed. */
typedef int (__cdecl *onexit_t)(void);
extern onexit_t __cdecl _onexit(onexit_t function);
extern void __cdecl _cexit(void);
typedef void(__cdecl *sighandler_t)(int);
extern sighandler_t __cdecl signal(int sig, sighandler_t func);

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)

static volatile int g_order[2];
static volatile int g_n;
static volatile int g_signal_called;

static int cleanup_a(void) { g_order[g_n++] = 1; return 0; }
static int cleanup_b(void) { g_order[g_n++] = 2; return 0; }
static void handler(int sig) { (void)sig; g_signal_called = 1; }

unsigned entry(void) {
    sighandler_t prev = signal(8 /* SIGFPE */, handler);
    CHECK(prev == 0);                       /* nothing set one before */
    sighandler_t prev2 = signal(8, handler);
    CHECK(prev2 == handler);                /* reports back what was just set */
    CHECK(!g_signal_called);                /* never actually invoked */

    CHECK(_onexit(cleanup_a) == cleanup_a); /* returns its argument */
    CHECK(_onexit(cleanup_b) == cleanup_b);
    _cexit();
    CHECK(g_n == 2 && g_order[0] == 2 && g_order[1] == 1); /* b then a: reverse order */

    g_n = 0;
    _cexit();                               /* the chain already ran: a no-op */
    CHECK(g_n == 0);
    return 0;
}
