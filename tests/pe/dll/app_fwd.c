/* Imports forwarded exports: two resolve through libfwd to libbase, and
 * one forwards to a Windows system symbol (kernel32!Sleep). */
__declspec(dllimport) unsigned fwd_add(unsigned a, unsigned b);
__declspec(dllimport) unsigned fwd_value(void);
__declspec(dllimport) void __stdcall fwd_sleep(unsigned ms);

unsigned entry(void) {
    fwd_sleep(0x700);
    return fwd_add(fwd_value(), 1);
}
