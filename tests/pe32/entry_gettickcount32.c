/* PE32 (32-bit) fixture for tequila-loader32's GetTickCount binding -
 * the first import whose correct value changes on every call, not
 * just one that happens to vary when the guest asks it to. */
__declspec(dllimport) unsigned long __stdcall GetTickCount(void);

unsigned entry(void) {
    return GetTickCount();
}
