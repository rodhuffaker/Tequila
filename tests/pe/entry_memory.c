/*
 * Exercises virtual memory, heaps and last-error through their kernel32
 * imports and exits with a bitmask of the checks that FAILED (0 = all
 * passed), so the guest itself asserts the semantics. No C runtime: loops
 * are written out because the compiler may otherwise call memset/memcpy.
 */
#include <stdint.h>

typedef void *HANDLE;
typedef unsigned DWORD;
typedef uint64_t SIZE_T;
typedef int BOOL;

__declspec(dllimport) void *__stdcall VirtualAlloc(void *addr, SIZE_T size, DWORD type, DWORD protect);
__declspec(dllimport) BOOL __stdcall VirtualFree(void *addr, SIZE_T size, DWORD type);
__declspec(dllimport) BOOL __stdcall VirtualProtect(void *addr, SIZE_T size, DWORD protect, DWORD *old);
__declspec(dllimport) HANDLE __stdcall HeapCreate(DWORD options, SIZE_T initial, SIZE_T maximum);
__declspec(dllimport) BOOL __stdcall HeapDestroy(HANDLE heap);
__declspec(dllimport) HANDLE __stdcall GetProcessHeap(void);
__declspec(dllimport) void *__stdcall HeapAlloc(HANDLE heap, DWORD flags, SIZE_T bytes);
__declspec(dllimport) BOOL __stdcall HeapFree(HANDLE heap, DWORD flags, void *mem);
__declspec(dllimport) void *__stdcall HeapReAlloc(HANDLE heap, DWORD flags, void *mem, SIZE_T bytes);
__declspec(dllimport) SIZE_T __stdcall HeapSize(HANDLE heap, DWORD flags, const void *mem);
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);

#define MEM_COMMIT 0x1000
#define MEM_RESERVE 0x2000
#define MEM_DECOMMIT 0x4000
#define MEM_RELEASE 0x8000
#define PAGE_READONLY 0x02
#define PAGE_READWRITE 0x04
#define HEAP_ZERO_MEMORY 0x08

static DWORD failed = 0;
static void check(int ok, int bit) { if (!ok) failed |= 1u << bit; }

static int all_zero(volatile unsigned char *p, SIZE_T n) {
    for (SIZE_T i = 0; i < n; i++) if (p[i]) return 0;
    return 1;
}

unsigned entry(void) {
    /* --- virtual memory --- */
    volatile unsigned char *p = VirtualAlloc(0, 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    check(p && ((uintptr_t)p & 0xFFFF) == 0, 0);
    if (p) {
        int ok = all_zero(p, 0x10000);
        for (SIZE_T i = 0; i < 0x10000; i += 0x800) p[i] = (unsigned char)(i >> 8 | 1);
        for (SIZE_T i = 0; i < 0x10000; i += 0x800) ok &= p[i] == (unsigned char)(i >> 8 | 1);
        check(ok, 1);

        DWORD old = 0;
        check(VirtualProtect((void *)p, 0x1000, PAGE_READONLY, &old) && old == PAGE_READWRITE, 2);
        SetLastError(0);
        check(!VirtualProtect((void *)p, 0x1000, PAGE_READWRITE, 0) && GetLastError() == 998, 3);

        /* Decommit a page that holds data, recommit it: it must be zero. */
        check(VirtualFree((void *)(p + 0x2000), 0x1000, MEM_DECOMMIT), 4);
        volatile unsigned char *again = VirtualAlloc((void *)(p + 0x2000), 0x1000, MEM_COMMIT, PAGE_READWRITE);
        check(again == p + 0x2000 && all_zero(again, 0x1000), 5);

        check(VirtualFree((void *)p, 0, MEM_RELEASE), 6);
        SetLastError(0);
        check(!VirtualFree((void *)p, 0, MEM_RELEASE) && GetLastError() == 487, 7);
    }
    SetLastError(0);
    check(VirtualAlloc(0, 0, MEM_COMMIT, PAGE_READWRITE) == 0 && GetLastError() == 87, 8);

    /* --- heaps --- */
    HANDLE heap = GetProcessHeap();
    volatile unsigned char *h = HeapAlloc(heap, HEAP_ZERO_MEMORY, 100);
    check(heap && h && ((uintptr_t)h & 15) == 0 && all_zero(h, 100) && HeapSize(heap, 0, (void *)h) == 100, 9);
    if (h) {
        for (int i = 0; i < 100; i++) h[i] = (unsigned char)(i + 1);
        volatile unsigned char *g = HeapReAlloc(heap, HEAP_ZERO_MEMORY, (void *)h, 5000);
        int ok = g != 0 && HeapSize(heap, 0, (void *)g) == 5000;
        for (int i = 0; ok && i < 100; i++) ok = g[i] == (unsigned char)(i + 1);
        ok = ok && all_zero(g + 100, 4900);
        check(ok, 10);
        check(HeapFree(heap, 0, (void *)g), 11);
        SetLastError(0);
        check(!HeapFree(heap, 0, (void *)g), 12); /* double free is refused, not a crash */
    }

    /* A private fixed-size heap: it refuses what does not fit, and a failed
     * HeapAlloc leaves the last error alone. */
    HANDLE small = HeapCreate(0, 0, 0x10000);
    check(small != 0 && small != heap, 13);
    SetLastError(55);
    check(small && HeapAlloc(small, 0, 0x20000) == 0 && GetLastError() == 55, 14);
    check(small && HeapAlloc(small, 0, 0x8000) != 0, 15);
    check(small && HeapDestroy(small), 16);
    check(!HeapDestroy(heap), 17); /* the process heap cannot be destroyed */

    SetLastError(1234);
    check(GetLastError() == 1234, 18);

    ExitProcess(failed);
    return 0xFFFF;
}
