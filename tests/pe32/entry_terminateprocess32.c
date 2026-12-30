/* PE32 (32-bit) fixture for tequila-loader32's standard exit imports:
 * TerminateProcess, whose real exit code is its *second* argument, so
 * a loader that read the wrong argument position (an easy mistake,
 * since ExitProcess/ExitThread both take the code as their only/first
 * argument) would be caught. */
__declspec(dllimport) int __stdcall TerminateProcess(void *process, unsigned code);

unsigned entry(void) {
    TerminateProcess((void *)0xFFFFFFFFu, 7); /* pseudo-handle, like GetCurrentProcess() */
    return 0;
}
