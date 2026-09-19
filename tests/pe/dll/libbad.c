/* Depends on libbase (so it is initialized first), then fails to load. */
__declspec(dllimport) void __stdcall Sleep(unsigned ms);
__declspec(dllimport) unsigned base_value(void);

__declspec(dllexport) unsigned bad_fn(void) { return base_value(); }

int __stdcall DllMain(void *instance, unsigned reason, void *reserved) {
    (void)instance;
    (void)reserved;
    Sleep(0x400 + reason);
    return reason == 1 ? 0 : 1;
}
