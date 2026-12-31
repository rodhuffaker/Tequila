/* PE32 (32-bit) fixture for tequila-loader32's whole CRITICAL_SECTION
 * family: InitializeCriticalSection(AndSpinCount)/EnterCriticalSection/
 * TryEnterCriticalSection/LeaveCriticalSection/DeleteCriticalSection.
 * This loader runs exactly one guest thread, so real contention can
 * never happen here - Enter/TryEnter always succeed immediately and
 * Leave/Delete are real no-ops, not simplified ones. Several real C
 * runtimes (MinGW's included) call InitializeCriticalSection during
 * their own startup to serialize heap access, so binding this family
 * matters well beyond a fixture that calls it directly. */
typedef struct {
    unsigned char opaque[24];
} CRITICAL_SECTION;

__declspec(dllimport) void __stdcall InitializeCriticalSection(CRITICAL_SECTION *);
__declspec(dllimport) int __stdcall InitializeCriticalSectionAndSpinCount(
    CRITICAL_SECTION *, unsigned long);
__declspec(dllimport) void __stdcall EnterCriticalSection(CRITICAL_SECTION *);
__declspec(dllimport) int __stdcall TryEnterCriticalSection(CRITICAL_SECTION *);
__declspec(dllimport) void __stdcall LeaveCriticalSection(CRITICAL_SECTION *);
__declspec(dllimport) void __stdcall DeleteCriticalSection(CRITICAL_SECTION *);

static CRITICAL_SECTION cs;

unsigned entry(void) {
    /* Deliberately not already zero, so the check below is a real
     * proof that InitializeCriticalSection actually wrote something,
     * not a tautology that would pass even if it did nothing (a
     * fresh static .bss variable already starts at zero). */
    for (unsigned i = 0; i < sizeof(cs.opaque); i++) {
        cs.opaque[i] = 0xFF;
    }
    InitializeCriticalSection(&cs);
    for (unsigned i = 0; i < sizeof(cs.opaque); i++) {
        if (cs.opaque[i] != 0) {
            return 0xDEAD0001;
        }
    }

    EnterCriticalSection(&cs);
    if (!TryEnterCriticalSection(&cs)) {
        return 0xDEAD0002;
    }
    LeaveCriticalSection(&cs);
    LeaveCriticalSection(&cs);
    DeleteCriticalSection(&cs);

    if (!InitializeCriticalSectionAndSpinCount(&cs, 4000)) {
        return 0xDEAD0003;
    }

    return 0x600DF00D;
}
