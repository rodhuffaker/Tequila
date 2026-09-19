/* Exports nothing of its own: libfwd.def forwards both to libbase. */
int __stdcall DllMain(void *instance, unsigned reason, void *reserved) {
    (void)instance; (void)reason; (void)reserved;
    return 1;
}
