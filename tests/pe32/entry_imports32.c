/* PE32 (32-bit) counterpart of tests/pe/entry_imports.c: imports
 * ExitProcess, so the image carries a real (4-byte-thunk) import table
 * for tequila-pe's PE32 parser to be tested against. */
__declspec(dllimport) void __stdcall ExitProcess(unsigned code);

unsigned entry(void) {
    ExitProcess(3);
    return 0;
}
