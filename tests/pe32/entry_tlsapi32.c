/* PE32 (32-bit) fixture for tequila-loader32's TlsGetValue/TlsSetValue
 * binding - dynamic thread-local storage addressed by a flat slot
 * index. Checks: an unset low slot (below TLS_MINIMUM_AVAILABLE,
 * usable even without ever calling TlsAlloc - real Windows's own
 * TEB.TlsSlots array always exists, zero-initialized) reads back as
 * NULL; setting and getting the same slot round-trips; two distinct
 * slots don't collide; an index at the real total boundary (1088,
 * confirmed against Wine's own TLS_MINIMUM_AVAILABLE + expansion-
 * bitmap capacity) fails both get and set. Returns one of several
 * distinct sentinels naming exactly which step failed, or
 * 0x600DF00D if every step succeeded. */

__declspec(dllimport) void *__stdcall TlsGetValue(unsigned long dwTlsIndex);
__declspec(dllimport) int __stdcall TlsSetValue(unsigned long dwTlsIndex, void *lpTlsValue);

unsigned entry(void) {
    if (TlsGetValue(0) != 0) return 0xDEAD0001; /* unset low slot reads back NULL. */

    if (!TlsSetValue(0, (void *)0x1111)) return 0xDEAD0002;
    if (TlsGetValue(0) != (void *)0x1111) return 0xDEAD0003;

    if (!TlsSetValue(5, (void *)0x2222)) return 0xDEAD0004;
    if (TlsGetValue(0) != (void *)0x1111) return 0xDEAD0005; /* slot 0 untouched. */
    if (TlsGetValue(5) != (void *)0x2222) return 0xDEAD0006;

    if (TlsGetValue(1088) != 0) return 0xDEAD0007; /* at the real total boundary: fails. */
    if (TlsSetValue(1088, (void *)0x3333)) return 0xDEAD0008;

    return 0x600DF00D;
}
