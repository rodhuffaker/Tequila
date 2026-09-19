/* Exits with a value computed by an application DLL, via ExitProcess: 42 if
 * pure_add works and the DLL saw a non-NULL lpvReserved (a static load),
 * 100 more if not. */
__declspec(dllimport) unsigned pure_add(unsigned a, unsigned b);
__declspec(dllimport) unsigned pure_attached_statically(void);
__declspec(dllimport) void __stdcall ExitProcess(unsigned code);

unsigned entry(void) {
    ExitProcess(pure_add(40, 2) + (pure_attached_statically() ? 0 : 100));
    return 0;
}
