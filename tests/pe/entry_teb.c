/* The thread environment block: what a real program reads through gs from
 * its first instruction (NtCurrentTeb, the PEB, the stack bounds). Returns 0
 * if every check passes, else 1 + the line of the first that failed. */
typedef unsigned long long u64;
typedef unsigned int u32;
typedef void *HANDLE;

__declspec(dllimport) HANDLE __stdcall GetModuleHandleA(const char *);
__declspec(dllimport) HANDLE __stdcall GetProcessHeap(void);
__declspec(dllimport) HANDLE __stdcall CreateThread(void *, u64, u32 (__stdcall *)(void *), void *, u32, u32 *);
__declspec(dllimport) u32 __stdcall WaitForSingleObject(HANDLE, u32);
__declspec(dllimport) u32 __stdcall GetCurrentThreadId(void);
__declspec(dllimport) u32 __stdcall GetCurrentProcessId(void);

static inline u64 gs_at(u32 offset) {
    u64 v;
    __asm__ volatile("movq %%gs:(%1), %0" : "=r"(v) : "r"((u64)offset));
    return v;
}

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)

static u64 g_thread_teb, g_thread_peb, g_thread_id, g_thread_base, g_thread_limit, g_thread_local;

static u32 __stdcall worker(void *arg) {
    (void)arg;
    int local;
    g_thread_teb = gs_at(0x30);
    g_thread_peb = gs_at(0x60);
    g_thread_id = gs_at(0x48);
    g_thread_base = gs_at(0x08);
    g_thread_limit = gs_at(0x10);
    g_thread_local = (u64)&local;
    return 7;
}

unsigned entry(void) {
    int local;
    u64 teb = gs_at(0x30);
    CHECK(teb != 0);
    CHECK(gs_at(0x00) == ~0ull);                      /* ExceptionList: end of chain */
    u64 base = gs_at(0x08), limit = gs_at(0x10);
    CHECK(limit < (u64)&local && (u64)&local < base); /* the stack it runs on */
    CHECK(gs_at(0x40) == GetCurrentProcessId());
    CHECK(gs_at(0x48) == GetCurrentThreadId());
    u64 peb = gs_at(0x60);
    CHECK(peb != 0);
    u64 image = *(u64 *)(peb + 0x10);                 /* PEB.ImageBaseAddress */
    CHECK(image == (u64)GetModuleHandleA(0));
    CHECK(*(u64 *)(peb + 0x30) == (u64)GetProcessHeap()); /* PEB.ProcessHeap */

    /* Another thread has a block of its own, in the same process. */
    HANDLE t = CreateThread(0, 0, worker, 0, 0, 0);
    CHECK(t != 0);
    CHECK(WaitForSingleObject(t, 5000) == 0);
    CHECK(g_thread_teb != 0 && g_thread_teb != teb);
    CHECK(g_thread_peb == peb);
    CHECK(g_thread_id != gs_at(0x48));
    CHECK(g_thread_limit < g_thread_local && g_thread_local < g_thread_base);
    return 0;
}
