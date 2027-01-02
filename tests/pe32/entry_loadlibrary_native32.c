/* PE32 (32-bit) fixture for tequila-loader32's LoadLibraryA/
 * GetModuleHandleA/GetProcAddress/FreeLibrary binding, against a DLL
 * name this loader already natively reimplements (KERNEL32.dll
 * itself) rather than a real second file on disk - see
 * Imports::bind_standard_dynamic_loading's own doc for why that case
 * has no real bytes to load at all. Checks: LoadLibraryA on a name
 * already bound here returns a real, nonzero handle; a second
 * LoadLibraryA call, case-insensitively, returns the exact same
 * handle (real reference counting, not a fresh copy); GetModuleHandleA
 * (no refcount of its own) finds that same handle too;
 * GetProcAddress against it resolves a real native binding
 * (GetCurrentProcessId) to a genuinely callable pointer whose result
 * matches a real, direct call to the same import; an unknown function
 * name and an ordinal lookup both come back NULL (never how a native
 * binding is registered); and FreeLibrary's own real refcount
 * unwinds exactly as many times as this handle was really retained.
 * Returns one of several distinct sentinels naming exactly which step
 * failed, or 0x600DF00D if every step succeeded. */

#define MAKEINTRESOURCEA(id) ((const char *)(unsigned long)(unsigned short)(id))

__declspec(dllimport) void *__stdcall LoadLibraryA(const char *);
__declspec(dllimport) void *__stdcall GetModuleHandleA(const char *);
__declspec(dllimport) void *__stdcall GetProcAddress(void *, const char *);
__declspec(dllimport) int __stdcall FreeLibrary(void *);
__declspec(dllimport) unsigned long __stdcall GetCurrentProcessId(void);

typedef unsigned long(__stdcall *getpid_fn_t)(void);

unsigned entry(void) {
    void *h1 = LoadLibraryA("KERNEL32.dll");
    if (!h1) return 0xDEAD0001;

    void *h2 = LoadLibraryA("kernel32.dll"); /* case-insensitive, same handle. */
    if (h2 != h1) return 0xDEAD0002;

    void *h3 = GetModuleHandleA("Kernel32.DLL"); /* no refcount of its own. */
    if (h3 != h1) return 0xDEAD0003;

    void *fn = GetProcAddress(h1, "GetCurrentProcessId");
    if (!fn) return 0xDEAD0004;
    unsigned long via_loaded = ((getpid_fn_t)fn)();
    unsigned long via_direct = GetCurrentProcessId();
    if (via_loaded != via_direct) return 0xDEAD0005;

    if (GetProcAddress(h1, "ThisFunctionDoesNotExist")) return 0xDEAD0006;
    if (GetProcAddress(h1, MAKEINTRESOURCEA(5))) return 0xDEAD0007; /* no native ordinals. */

    if (!FreeLibrary(h1)) return 0xDEAD0008; /* 2 -> 1: still referenced by h2's load. */
    if (!FreeLibrary(h1)) return 0xDEAD0009; /* 1 -> 0: really retired now. */
    if (FreeLibrary(h1)) return 0xDEAD000A; /* already gone. */

    return 0x600DF00D;
}
