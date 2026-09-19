/*
 * Depends on libbase. DllMain refuses to load (returns FALSE) unless
 * libbase has already been initialized, so a wrong initialization order
 * shows up as a failed load, produced by real compiled code.
 */
__declspec(dllimport) void __stdcall Sleep(unsigned ms);
__declspec(dllimport) unsigned base_add(unsigned a, unsigned b);
__declspec(dllimport) unsigned base_value(void);
__declspec(dllimport) unsigned base_attach_count(void);

__declspec(dllexport) unsigned mid_compute(unsigned x) { return base_add(x, base_value()); }

int __stdcall DllMain(void *instance, unsigned reason, void *reserved) {
    (void)instance;
    (void)reserved;
    if (reason == 1 && base_attach_count() != 1) return 0;
    Sleep(0x200 + reason);
    return 1;
}
