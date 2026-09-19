/*
 * Leaf DLL. DllMain reports each notification through Sleep(0x100 + reason)
 * so tests can observe order (a test binds Sleep to a recorder); the
 * counters let other modules check whether this one has been initialized.
 */
__declspec(dllimport) void __stdcall Sleep(unsigned ms);
__declspec(dllimport) unsigned __stdcall GetTickCount(void);

static volatile unsigned attach_count = 0;

__declspec(dllexport) unsigned base_value(void) { return 100; }
__declspec(dllexport) unsigned base_add(unsigned a, unsigned b) { return a + b; }
__declspec(dllexport) unsigned base_attach_count(void) { return attach_count; }
/* A DLL calling a system import through its own IAT. */
__declspec(dllexport) unsigned base_tick(void) { return GetTickCount(); }

int __stdcall DllMain(void *instance, unsigned reason, void *reserved) {
    (void)instance;
    (void)reserved;
    if (reason == 1) attach_count++;
    Sleep(0x100 + reason);
    return 1;
}
