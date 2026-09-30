/* Forwarder-only DLL for direct GetProcAddress regression coverage. */
int __stdcall DllMain(void *instance, unsigned reason, void *reserved) {
    (void)instance; (void)reason; (void)reserved;
    return 1;
}
