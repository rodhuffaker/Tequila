/* PE32 (32-bit) fixture for tequila-loader32's first stateful import
 * pair: SetLastError/GetLastError. Unlike every earlier binding, the
 * two IAT slots here must share one real value, not just each
 * independently return something fixed. */
__declspec(dllimport) void __stdcall SetLastError(unsigned long code);
__declspec(dllimport) unsigned long __stdcall GetLastError(void);

unsigned entry(void) {
    SetLastError(42);
    return GetLastError();
}
