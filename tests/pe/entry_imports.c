/* Imports ExitProcess, so the image carries an import table that Tequila
 * cannot resolve yet; used to check the runtime refuses to run it. */
__declspec(dllimport) void __stdcall ExitProcess(unsigned code);

unsigned entry(void) {
    ExitProcess(3);
    return 0;
}
