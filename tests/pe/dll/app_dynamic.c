/* Exits with plug_add(40, 2), computed by libplug.dll: nothing in this
 * executable's own import table names that DLL. It is found, mapped, bound
 * and attached entirely at run time, through LoadLibraryA and
 * GetProcAddress (TQ68). */
typedef unsigned long long u64;
typedef void *HANDLE;

__declspec(dllimport) HANDLE __stdcall LoadLibraryA(const char *);
__declspec(dllimport) void *__stdcall GetProcAddress(HANDLE, const char *);
__declspec(dllimport) void __stdcall ExitProcess(unsigned code);

unsigned entry(void) {
    HANDLE h = LoadLibraryA("libplug.dll");
    if (!h) ExitProcess(1);

    unsigned (__stdcall *add)(unsigned, unsigned) =
        (unsigned (__stdcall *)(unsigned, unsigned))(u64)GetProcAddress(h, "plug_add");
    int (__stdcall *attached)(void) =
        (int (__stdcall *)(void))(u64)GetProcAddress(h, "plug_attached_dynamically");
    if (!add || !attached) ExitProcess(2);
    if (!attached()) ExitProcess(3);

    ExitProcess(add(40, 2));
    return 0;
}
