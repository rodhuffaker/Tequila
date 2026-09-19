/* exe -> libmid -> libbase, plus libbase used directly and a system import
 * reached through a DLL. Result: mid_compute(5) + base_tick(). */
__declspec(dllimport) void __stdcall Sleep(unsigned ms);
__declspec(dllimport) unsigned mid_compute(unsigned x);
__declspec(dllimport) unsigned base_tick(void);

unsigned entry(void) {
    unsigned v = mid_compute(5);
    Sleep(0x300);
    return v + base_tick();
}
