/* PE32 (32-bit) fixture for tequila-loader32's GetCurrentThreadId
 * binding - a different IAT slot and a different real OS value than
 * entry_getcurrentprocessid32.exe's GetCurrentProcessId, so a loader
 * that only happened to wire up one correctly can't pass by accident. */
__declspec(dllimport) unsigned long __stdcall GetCurrentThreadId(void);

unsigned entry(void) {
    return GetCurrentThreadId();
}
