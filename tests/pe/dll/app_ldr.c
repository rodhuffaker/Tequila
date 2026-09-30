/* TQ80: PEB.Ldr and its three module lists. */
#include <windows.h>
#include <winternl.h>
#include <stddef.h>

typedef struct {
    LIST_ENTRY InLoadOrderLinks;
    LIST_ENTRY InMemoryOrderLinks;
    LIST_ENTRY InInitializationOrderLinks;
    PVOID DllBase;
    PVOID EntryPoint;
    ULONG SizeOfImage;
    UNICODE_STRING FullDllName;
    UNICODE_STRING BaseDllName;
} LDR_ENTRY;

typedef struct {
    ULONG Length;
    BOOLEAN Initialized;
    PVOID SsHandle;
    LIST_ENTRY InLoadOrderModuleList;
    LIST_ENTRY InMemoryOrderModuleList;
    LIST_ENTRY InInitializationOrderModuleList;
} LDR_DATA;

/* This layout is not in Microsoft's own headers: MinGW's winternl.h leaves
 * most of PEB_LDR_DATA and LDR_DATA_TABLE_ENTRY as anonymous Reserved
 * bytes (see docs/BEHAVIOR_LEDGER.md's TQ80 entry for the public
 * reverse-engineering references it matches instead). What winternl.h
 * does name is checked directly below; the rest is checked against the
 * exact size of the Reserved regions surrounding those named fields, which
 * only lines up if this struct's fields sit where this comment says. */
_Static_assert(offsetof(LDR_DATA, InLoadOrderModuleList) == 0x10, "load order list");
_Static_assert(offsetof(LDR_DATA, InMemoryOrderModuleList) == 0x20, "memory order list");
_Static_assert(offsetof(LDR_DATA, InInitializationOrderModuleList) == 0x30, "init order list");
_Static_assert(offsetof(LDR_ENTRY, InLoadOrderLinks) == 0x00, "load order links");
_Static_assert(offsetof(LDR_ENTRY, InMemoryOrderLinks) == 0x10, "memory order links");
_Static_assert(offsetof(LDR_ENTRY, InInitializationOrderLinks) == 0x20, "init order links");
_Static_assert(offsetof(LDR_ENTRY, DllBase) == 0x30, "dll base");
_Static_assert(offsetof(LDR_ENTRY, EntryPoint) == 0x38, "entry point");
_Static_assert(offsetof(LDR_ENTRY, SizeOfImage) == 0x40, "size of image");
_Static_assert(offsetof(LDR_ENTRY, FullDllName) == 0x48, "full dll name");
_Static_assert(offsetof(LDR_ENTRY, BaseDllName) == 0x58, "base dll name");
/* Cross-checked against the toolchain's own, partial winternl.h: its
 * Reserved1/Reserved2 blobs are exactly sized to hold Length, Initialized
 * and SsHandle before InMemoryOrderModuleList, and likewise for the entry. */
_Static_assert(offsetof(PEB, Ldr) == 0x18, "peb ldr");
_Static_assert(offsetof(PEB_LDR_DATA, InMemoryOrderModuleList) == 0x20, "winternl memory order list");
_Static_assert(offsetof(LDR_DATA_TABLE_ENTRY, InMemoryOrderLinks) == 0x10, "winternl memory order links");
_Static_assert(offsetof(LDR_DATA_TABLE_ENTRY, DllBase) == 0x30, "winternl dll base");
_Static_assert(offsetof(LDR_DATA_TABLE_ENTRY, Reserved3) == 0x38, "winternl entry point region");
_Static_assert(offsetof(LDR_DATA_TABLE_ENTRY, FullDllName) == 0x48, "winternl full dll name");
_Static_assert(offsetof(LDR_DATA_TABLE_ENTRY, Reserved4) == 0x58, "winternl base dll name region");

#define CHECK(c) do { if (!(c)) return __LINE__; } while (0)
__declspec(dllimport) unsigned base_add(unsigned, unsigned);

static LDR_DATA *ldr(void) {
    PEB *peb;
    __asm__ volatile("movq %%gs:0x60, %0" : "=r"(peb));
    return (LDR_DATA *)peb->Ldr;
}

static int wide_eq(UNICODE_STRING *s, const wchar_t *expected) {
    size_t n = 0;
    while (expected[n]) ++n;
    return s->Length == n * 2 && s->Buffer && lstrcmpW(s->Buffer, expected) == 0;
}

/* Walks `head`'s list forward through `link_offset` within each LDR_ENTRY,
 * checking every node's Blink points back to where the walk came from and
 * that it returns to `head` within `max` steps (guarding against a cycle
 * that never reaches it back). Fills `out` with each entry's own address.
 * Returns the count, or -1 if the list is not a well-formed, `max`-bounded
 * circular list. */
static int walk(LIST_ENTRY *head, size_t link_offset, void **out, int max) {
    int n = 0;
    LIST_ENTRY *prev = head;
    LIST_ENTRY *cur = head->Flink;
    while (cur != head) {
        if (n >= max || cur->Blink != prev) return -1;
        out[n++] = (BYTE *)cur - link_offset;
        prev = cur;
        cur = cur->Flink;
    }
    return cur->Blink == prev ? n : -1;
}

unsigned entry(void) {
    CHECK(base_add(2, 3) == 5);
    HMODULE plug = LoadLibraryA("libplug.dll");
    CHECK(plug != 0);

    LDR_DATA *data = ldr();
    CHECK(data != 0);
    /* 0x58: the whole PEB_LDR_DATA, including the fields after the three
     * lists this fixture's own struct leaves out. */
    CHECK(data->Length == 0x58 && data->Initialized == 1);

    enum { MAX = 8 };
    void *load_order[MAX], *memory_order[MAX], *init_order[MAX];
    int n_load = walk(&data->InLoadOrderModuleList,
        offsetof(LDR_ENTRY, InLoadOrderLinks), load_order, MAX);
    int n_memory = walk(&data->InMemoryOrderModuleList,
        offsetof(LDR_ENTRY, InMemoryOrderLinks), memory_order, MAX);
    int n_init = walk(&data->InInitializationOrderModuleList,
        offsetof(LDR_ENTRY, InInitializationOrderLinks), init_order, MAX);
    /* The exe, the statically-imported libbase.dll and the dynamically
     * loaded libplug.dll: three modules, all already loaded by the time
     * this runs (unlike a dynamically-loaded DLL's own DllMain, which does
     * not yet see itself or a same-batch sibling here; see the TQ80 ledger
     * entry). */
    CHECK(n_load == 3 && n_memory == 3 && n_init == 3);
    /* Tequila gives every list the executable, then application modules in
     * load order (a documented simplification: real Windows' three lists
     * can differ), so the three walks agree node for node. */
    for (int i = 0; i < 3; ++i) {
        CHECK(load_order[i] == memory_order[i] && memory_order[i] == init_order[i]);
    }

    HMODULE exe = GetModuleHandleW(0);
    HMODULE base = GetModuleHandleA("libbase.dll");
    CHECK(exe != 0 && base != 0);
    HMODULE expect_base[] = { exe, base, plug };
    const wchar_t *expect_name[] = { 0, L"libbase.dll", L"LiBpLuG.dll" };
    for (int i = 0; i < 3; ++i) {
        LDR_ENTRY *e = (LDR_ENTRY *)load_order[i];
        CHECK(e->DllBase == expect_base[i]);
        CHECK(e->SizeOfImage > 0);
        if (expect_name[i]) CHECK(wide_eq(&e->BaseDllName, expect_name[i]));
        CHECK((UINT_PTR)e->EntryPoint >= (UINT_PTR)e->DllBase &&
              (UINT_PTR)e->EntryPoint < (UINT_PTR)e->DllBase + e->SizeOfImage);
    }
    return 0;
}
