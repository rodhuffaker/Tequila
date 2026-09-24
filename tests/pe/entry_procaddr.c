/* LoadLibrary, GetModuleHandle, GetProcAddress and FreeLibrary on Windows'
 * own DLLs: the address handed out is callable and is the implementation an
 * import would have reached. Returns 0 if every check passes, else 1 + the
 * line of the first that failed. */
typedef unsigned long long u64;
typedef unsigned int u32;
typedef void *HANDLE;


__declspec(dllimport) HANDLE __stdcall LoadLibraryA(const char *);
__declspec(dllimport) HANDLE __stdcall GetModuleHandleA(const char *);
__declspec(dllimport) void *__stdcall GetProcAddress(HANDLE, const char *);
__declspec(dllimport) int __stdcall FreeLibrary(HANDLE);
__declspec(dllimport) u32 __stdcall GetLastError(void);
__declspec(dllimport) int __stdcall lstrlenA(const char *);

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)

unsigned entry(void) {
    HANDLE k = LoadLibraryA("kernel32.dll");
    CHECK(k != 0);
    CHECK(GetModuleHandleA("KERNEL32") == k);      /* the same module, by any spelling */
    CHECK(LoadLibraryA("C:\\Windows\\System32\\kernel32.dll") == k);

    /* An implemented function: callable through the pointer. */
    int (__stdcall *len)(const char *) = (int (__stdcall *)(const char *))(u64)GetProcAddress(k, "lstrlenA");
    CHECK(len != 0);
    CHECK(len("abcd") == 4);
    CHECK((void *)len == (void *)lstrlenA);        /* the import's own address */

    /* A function nothing implements, and a module that is not there. */
    CHECK(GetProcAddress(k, "NoSuchFunction") == 0);
    CHECK(GetLastError() == 127);                  /* ERROR_PROC_NOT_FOUND */
    CHECK(LoadLibraryA("nosuchmodule.dll") == 0);
    CHECK(GetLastError() == 126);                  /* ERROR_MOD_NOT_FOUND */

    /* A different system DLL has a handle of its own. */
    HANDLE u = LoadLibraryA("user32.dll");
    CHECK(u != 0 && u != k);
    CHECK(GetProcAddress(u, "MessageBoxA") != 0);
    CHECK(GetProcAddress(u, "lstrlenA") == 0);     /* not in that DLL */

    CHECK(FreeLibrary(u));
    CHECK(!FreeLibrary((HANDLE)0x1234));
    return 0;
}
