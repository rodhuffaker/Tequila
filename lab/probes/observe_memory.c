/*
 * Observes memory and heap semantics in the corner cases the ledger marks
 * INFERRED: error codes for misuse, what committing committed pages does,
 * and what heaps do with pointers they do not recognize.
 */
#include "observe.h"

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

#define MEM_COMMIT 0x1000
#define MEM_RESERVE 0x2000
#define MEM_DECOMMIT 0x4000
#define MEM_RELEASE 0x8000
#define MEM_TOP_DOWN 0x100000
#define MEM_RESET 0x80000
#define PAGE_NOACCESS 1
#define PAGE_READONLY 2
#define PAGE_READWRITE 4
#define PAGE_WRITECOPY 8
#define PAGE_GUARD 0x100

unsigned entry(void) {
    /* ---- VirtualAlloc ---- */
    volatile unsigned char *p = VirtualAlloc(0, 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    emit("valloc.basic.granularity_offset", (uint64_t)p & 0xFFFF);
    OBSERVE("valloc.size_zero", VirtualAlloc(0, 0, MEM_COMMIT, PAGE_READWRITE));
    OBSERVE("valloc.no_type", VirtualAlloc(0, 0x1000, 0, PAGE_READWRITE));
    OBSERVE("valloc.bad_protect", VirtualAlloc(0, 0x1000, MEM_COMMIT, 0x3));
    OBSERVE("valloc.writecopy", VirtualAlloc(0, 0x1000, MEM_COMMIT, PAGE_WRITECOPY));
    void *g = VirtualAlloc(0, 0x2000, MEM_COMMIT, PAGE_READWRITE | PAGE_GUARD);
    emit("valloc.guard_page.nonzero", g != 0);
    emit("valloc.top_down.nonzero", VirtualAlloc(0, 0x1000, MEM_COMMIT | MEM_RESERVE | MEM_TOP_DOWN, PAGE_READWRITE) != 0);
    void *r = VirtualAlloc(0, 0x1000, MEM_RESET, PAGE_READWRITE);
    emit("valloc.reset_on_fresh.nonzero", r != 0);
    OBSERVE("valloc.reserve_at_taken", VirtualAlloc((void *)p, 0x1000, MEM_RESERVE, PAGE_READWRITE));
    OBSERVE("valloc.commit_outside_reservation", VirtualAlloc((void *)((uintptr_t)p + 0x20000), 0x1000, MEM_COMMIT, PAGE_READWRITE));
    OBSERVE("valloc.commit_null_address_only_commit", VirtualAlloc(0, 0x1000, MEM_COMMIT, PAGE_READWRITE) != 0);

    /* Committing pages that are already committed. */
    if (p) {
        p[0x100] = 0x5A;
        void *again = VirtualAlloc((void *)p, 0x1000, MEM_COMMIT, PAGE_READONLY);
        emit("valloc.recommit.returns_page_base", again == (void *)p);
        emit("valloc.recommit.keeps_contents", p[0x100] == 0x5A);
        DWORD old = 0;
        VirtualProtect((void *)p, 0x1000, PAGE_READWRITE, &old);
        emit("valloc.recommit.changed_protection_to_readonly", old == PAGE_READONLY);
    }

    /* ---- VirtualFree ---- */
    OBSERVE("vfree.release_nonzero_size", VirtualFree((void *)p, 0x1000, MEM_RELEASE));
    OBSERVE("vfree.release_interior", VirtualFree((void *)((uintptr_t)p + 0x1000), 0, MEM_RELEASE));
    OBSERVE("vfree.unallocated", VirtualFree((void *)0x10000, 0, MEM_RELEASE));
    OBSERVE("vfree.no_type", VirtualFree((void *)p, 0, 0));
    OBSERVE("vfree.both_types", VirtualFree((void *)p, 0, MEM_RELEASE | MEM_DECOMMIT));
    OBSERVE("vfree.decommit_size_zero_at_base", VirtualFree((void *)p, 0, MEM_DECOMMIT));
    OBSERVE("vfree.release", VirtualFree((void *)p, 0, MEM_RELEASE));
    OBSERVE("vfree.release_twice", VirtualFree((void *)p, 0, MEM_RELEASE));

    /* ---- VirtualProtect ---- */
    p = VirtualAlloc(0, 0x3000, MEM_RESERVE, PAGE_READWRITE);
    DWORD old = 0xFF;
    OBSERVE("vprotect.uncommitted", VirtualProtect((void *)p, 0x1000, PAGE_READONLY, &old));
    VirtualAlloc((void *)p, 0x1000, MEM_COMMIT, PAGE_READWRITE);
    OBSERVE("vprotect.partly_committed_range", VirtualProtect((void *)p, 0x2000, PAGE_READONLY, &old));
    OBSERVE("vprotect.null_old_pointer", VirtualProtect((void *)p, 0x1000, PAGE_READONLY, 0));
    OBSERVE("vprotect.bad_protect", VirtualProtect((void *)p, 0x1000, 0x3, &old));
    OBSERVE("vprotect.size_zero", VirtualProtect((void *)p, 0, PAGE_READONLY, &old));
    OBSERVE("vprotect.on_own_code", VirtualProtect((void *)&entry, 0x10, PAGE_READWRITE, &old));
    emit("vprotect.on_own_code.old", old);
    VirtualFree((void *)p, 0, MEM_RELEASE);

    /* ---- heaps ---- */
    HANDLE heap = GetProcessHeap();
    unsigned char *m = HeapAlloc(heap, 0, 0);
    emit("heap.zero_size.nonzero", m != 0);
    emit("heap.zero_size.size", m ? HeapSize(heap, 0, m) : 0);
    emit("heap.alignment_offset", (uint64_t)HeapAlloc(heap, 0, 1) & 15);
    OBSERVE("heap.free_null", HeapFree(heap, 0, 0));
    OBSERVE("heap.free_interior_pointer", HeapFree(heap, 0, m + 1));
    OBSERVE("heap.size_of_interior_pointer", HeapSize(heap, 0, m + 1));
    OBSERVE("heap.realloc_null", HeapReAlloc(heap, 0, 0, 16) != 0);
    HANDLE other = HeapCreate(0, 0, 0);
    OBSERVE("heap.free_in_wrong_heap", HeapFree(other, 0, m));
    OBSERVE("heap.destroy_process_heap", HeapDestroy(heap));
    OBSERVE("heap.destroy_bogus_handle", HeapDestroy((HANDLE)0x1234));
    HANDLE fixed = HeapCreate(0, 0, 0x10000);
    OBSERVE("heap.fixed.too_large", HeapAlloc(fixed, 0, 0x20000) != 0);
    OBSERVE("heap.fixed.realloc_in_place_only_too_large", HeapReAlloc(fixed, 0x10, HeapAlloc(fixed, 0, 16), 0x8000) != 0);
    OBSERVE("heap.create_initial_larger_than_max", HeapCreate(0, 0x20000, 0x10000) != 0);
    /* A double free is the interesting one: on modern Windows this may
     * terminate the process (heap corruption) instead of returning. The
     * probe prints a marker first so that outcome is visible. */
    emit_raw("heap.double_free.about_to_run=1\n");
    HeapFree(heap, 0, m);
    OBSERVE("heap.double_free", HeapFree(heap, 0, m));
    HeapDestroy(other); HeapDestroy(fixed);

    ExitProcess(0);
    return 0;
}
