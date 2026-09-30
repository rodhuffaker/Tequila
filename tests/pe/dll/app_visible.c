#include <windows.h>
#include <winternl.h>
static unsigned module_count(void) {
    PEB *peb;
    __asm__ volatile("movq %%gs:0x60, %0" : "=r"(peb));
    LIST_ENTRY *head = &peb->Ldr->InMemoryOrderModuleList;
    LIST_ENTRY *node = head->Flink;
    unsigned count = 0;
    while (node != head && count < 64) {
        if (node->Flink->Blink != node || node->Blink->Flink != node) return 100;
        node = node->Flink;
        ++count;
    }
    return count;
}
#define CHECK(c, code) do { if (!(c)) ExitProcess(code); } while (0)
unsigned entry(void) {
    unsigned initial = module_count();
    for (unsigned i = 0; i < 2; ++i) {
        CHECK(!LoadLibraryA("librefuse.dll"), 1);
        CHECK(GetLastError() == ERROR_DLL_INIT_FAILED, 2);
        CHECK(!GetModuleHandleA("librefuse.dll"), 3);
        CHECK(!GetModuleHandleA("libplug.dll"), 4);
        CHECK(GetModuleHandleA("libpure.dll"), 5);
        CHECK(module_count() == initial + 1, 6);
    }
    HMODULE h = LoadLibraryA("libvisible.dll");
    CHECK(h, 7);
    int (*visible)(void) = (int (*)(void))(ULONG_PTR)GetProcAddress(h, "visible_on_attach");
    CHECK(visible && visible(), 8);
    CHECK(module_count() == initial + 3, 9);
    ExitProcess(42);
    return 0;
}
