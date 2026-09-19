/* Half of a dependency cycle: libcyca imports libcycb and vice versa. Each
 * DllMain calls the other's function, so it only returns TRUE if the IAT
 * link across the cycle is in place by the time DllMain runs. */
__declspec(dllimport) void __stdcall Sleep(unsigned ms);
__declspec(dllimport) unsigned cycb_fn(void);

__declspec(dllexport) unsigned cyca_fn(void) { return 10; }

int __stdcall DllMain(void *instance, unsigned reason, void *reserved) {
    (void)instance; (void)reserved;
    Sleep(0x500 + reason);
    return reason != 1 || cycb_fn() == 20;
}
