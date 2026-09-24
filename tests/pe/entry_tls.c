/* Thread-local storage from the PE TLS directory: each thread starts from
 * the template, changes to it are its own, the zero-filled tail is zero, and
 * the TLS callbacks are called for the process and each thread. Returns 0 if
 * every check passes, else 1 + the line of the first that failed. */
typedef unsigned long long u64;
typedef unsigned int u32;
typedef void *HANDLE;

__declspec(dllimport) HANDLE __stdcall CreateThread(void *, u64, u32 (__stdcall *)(void *), void *, u32, u32 *);
__declspec(dllimport) u32 __stdcall WaitForSingleObject(HANDLE, u32);

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)

/* The template: start marker, the initialized data, end marker. */
__attribute__((section(".tls$AAA"))) char tls_start[1];
__attribute__((section(".tls$BBB"))) int tls_counter = 5;
__attribute__((section(".tls$BBB"))) int tls_second = 6;
__attribute__((section(".tls$ZZZ"))) char tls_end[1];

u32 _tls_index = 0xFFFFFFFFu; /* the loader stores the real one */

static char *tls_block(void) {
    u64 array;
    __asm__ volatile("movq %%gs:0x58, %0" : "=r"(array));
    return ((char **)array)[_tls_index];
}
#define TLS(var) (*(__typeof__(var) *)(tls_block() + ((char *)&(var) - tls_start)))

/* What the callbacks saw, kept in ordinary memory. */
static volatile int g_process_attach, g_thread_attach, g_thread_detach;
static volatile u64 g_callback_base;

static void __stdcall tls_callback(void *module, u32 reason, void *reserved) {
    (void)reserved;
    g_callback_base = (u64)module;
    if (reason == 1) g_process_attach++;
    if (reason == 2) g_thread_attach++;
    if (reason == 3) g_thread_detach++;
}

typedef void (__stdcall *TLS_CALLBACK)(void *, u32, void *);
const TLS_CALLBACK tls_callbacks[] = { tls_callback, 0 };

typedef struct {
    u64 start, end, index, callbacks;
    u32 zero_fill, characteristics;
} TLS_DIRECTORY;

/* The linker finds the directory by this name. 16 zero bytes follow the data. */
const TLS_DIRECTORY _tls_used = {
    (u64)tls_start, (u64)tls_end, (u64)&_tls_index, (u64)tls_callbacks, 16, 0
};

static volatile int g_thread_saw, g_thread_zero_ok, g_thread_after;

static u32 __stdcall worker(void *arg) {
    (void)arg;
    g_thread_saw = TLS(tls_counter);   /* the template, not the main thread's 9 */
    TLS(tls_counter) = 77;
    g_thread_after = TLS(tls_counter);
    char *tail = tls_block() + (tls_end - tls_start);
    g_thread_zero_ok = 1;
    for (int i = 0; i < 16; i++) if (tail[i] != 0) g_thread_zero_ok = 0;
    return 0;
}

unsigned entry(void) {
    CHECK(g_process_attach == 1);               /* before the entry point */
    CHECK(_tls_index != 0xFFFFFFFFu);
    CHECK(TLS(tls_counter) == 5 && TLS(tls_second) == 6);
    TLS(tls_counter) = 9;

    HANDLE t = CreateThread(0, 0, worker, 0, 0, 0);
    CHECK(t != 0);
    CHECK(WaitForSingleObject(t, 5000) == 0);
    CHECK(g_thread_saw == 5);                   /* its own copy, from the template */
    CHECK(g_thread_after == 77);
    CHECK(g_thread_zero_ok);
    CHECK(TLS(tls_counter) == 9);               /* the main thread's is untouched */
    CHECK(g_thread_attach == 1 && g_thread_detach == 1);
    return 0;
}
