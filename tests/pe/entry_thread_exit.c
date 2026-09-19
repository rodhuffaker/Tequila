/*
 * ExitProcess from a secondary thread while the main thread is blocked
 * forever. The whole process must end with that code, promptly: the main
 * thread is woken and stopped, not left waiting.
 */
typedef void *HANDLE;
typedef unsigned DWORD;
typedef int BOOL;
typedef const unsigned short *LPCWSTR;

__declspec(dllimport) HANDLE __stdcall CreateThread(void *a, unsigned long long s, DWORD(__stdcall *f)(void *), void *p, DWORD flags, DWORD *id);
__declspec(dllimport) HANDLE __stdcall CreateEventW(void *a, BOOL manual, BOOL initial, LPCWSTR name);
__declspec(dllimport) DWORD __stdcall WaitForSingleObject(HANDLE h, DWORD ms);
__declspec(dllimport) void __stdcall Sleep(DWORD ms);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);

static DWORD __stdcall thread(void *p) {
    (void)p;
    Sleep(50);
    ExitProcess(23);
    return 1;
}

unsigned entry(void) {
    HANDLE never = CreateEventW(0, 1, 0, 0);
    CreateThread(0, 0, thread, 0, 0, 0);
    WaitForSingleObject(never, 0xFFFFFFFFu); /* nothing ever sets it */
    return 77; /* not reached */
}
