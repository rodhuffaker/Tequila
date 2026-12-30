/* PE32 (32-bit) fixture for tequila-loader32's standard exit imports:
 * ExitThread, a different real IAT slot than entry_imports32.exe's
 * ExitProcess, so a loader that only happened to wire up ExitProcess
 * correctly can't pass by accident. */
__declspec(dllimport) void __stdcall ExitThread(unsigned code);

unsigned entry(void) {
    ExitThread(5);
    return 0;
}
