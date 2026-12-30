/* PE32 (32-bit) fixture for tequila-loader32's first ordinary (non-
 * exiting) real import binding: GetCurrentProcessId, a zero-argument
 * function whose return value the test can check against the real
 * OS process id, not just an arbitrary closure's own made-up result. */
__declspec(dllimport) unsigned long __stdcall GetCurrentProcessId(void);

unsigned entry(void) {
    return GetCurrentProcessId();
}
