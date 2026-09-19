__declspec(dllimport) void __stdcall Sleep(unsigned ms);
__declspec(dllimport) unsigned cyca_fn(void);

__declspec(dllexport) unsigned cycb_fn(void) { return 20; }

int __stdcall DllMain(void *instance, unsigned reason, void *reserved) {
    (void)instance; (void)reserved;
    Sleep(0x600 + reason);
    return reason != 1 || cyca_fn() == 10;
}
