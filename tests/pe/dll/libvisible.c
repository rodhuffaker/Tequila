/* TQ81: dynamic attach callbacks can inspect the entire mapped batch. */
#include <windows.h>
#include <winternl.h>
__declspec(dllimport) unsigned plug_add(unsigned, unsigned);
static int visible;
static int listed(void *base) {
    PEB *peb;
    __asm__ volatile("movq %%gs:0x60, %0" : "=r"(peb));
    LIST_ENTRY *head = &peb->Ldr->InMemoryOrderModuleList;
    LIST_ENTRY *node = head->Flink;
    for (unsigned i = 0; node != head && i < 64; ++i, node = node->Flink) {
        LDR_DATA_TABLE_ENTRY *entry = CONTAINING_RECORD(node, LDR_DATA_TABLE_ENTRY, InMemoryOrderLinks);
        if (entry->DllBase == base) return 1;
    }
    return 0;
}
__declspec(dllexport) int visible_on_attach(void) { return visible; }
BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID reserved) {
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        char path[256];
        HMODULE self = GetModuleHandleA(SELF_NAME);
        HMODULE dep = GetModuleHandleA("libplug.dll");
        visible = self == instance && dep && listed(self) && listed(dep)
            && GetModuleFileNameA(self, path, sizeof(path))
            && GetProcAddress(self, "visible_on_attach")
            && LoadLibraryA(SELF_NAME) == self && plug_add(20, 22) == 42;
        /* A nested successful load must survive the outer batch's failure. */
        if (!LoadLibraryA("libpure.dll")) return FALSE;
#ifdef FAIL_ATTACH
        return FALSE;
#else
        return visible;
#endif
    }
    return TRUE;
}
