#include <windows.h>
__declspec(dllimport) unsigned notify_status(void);
__declspec(dllimport) void notify_set(int);
static HANDLE ready, go;
static void (*dep_set)(int), (*dyn_set)(int);
static DWORD WINAPI sleeper(void *unused) {
    (void)unused; SetEvent(ready); Sleep(INFINITE); return 1;
}
static DWORD WINAPI worker(void *old) {
    if (old) {
        SetEvent(ready);
        if (WaitForSingleObject(go, 5000) != WAIT_OBJECT_0) return 1;
    }
    notify_set(77); dep_set(77); dyn_set(77);
    if (!old) ExitThread(42);
    return 42;
}
#define CHECK(c, code) do { if (!(c)) return code; } while (0)
unsigned entry(void) {
    HMODULE dep = GetModuleHandleA("libnotify_dep.dll");
    unsigned (*dep_status)(void) = (unsigned (*)(void))(ULONG_PTR)GetProcAddress(dep, "notify_status");
    dep_set = (void (*)(int))(ULONG_PTR)GetProcAddress(dep, "notify_set");
    ready = CreateEventA(0, TRUE, FALSE, 0); go = CreateEventA(0, TRUE, FALSE, 0);
    CHECK(dep_set && dep_status && ready && go, 1);
    HANDLE old = CreateThread(0, 0, worker, (void *)1, 0, 0);
    CHECK(old && WaitForSingleObject(ready, 5000) == WAIT_OBJECT_0, 2);
    CHECK(notify_status() == 10 && dep_status() == 10, 3);
    HMODULE dyn = LoadLibraryA("libnotify_dyn.dll");
    unsigned (*dyn_status)(void) = (unsigned (*)(void))(ULONG_PTR)GetProcAddress(dyn, "notify_status");
    dyn_set = (void (*)(int))(ULONG_PTR)GetProcAddress(dyn, "notify_set");
    CHECK(dyn && dyn_set && dyn_status && dyn_status() == 0, 4);
    CHECK(LoadLibraryA("libnotify_dyn.dll") == dyn, 5); /* Final detach ignores remaining refs. */
    HMODULE transient = LoadLibraryA("libnotify_temp.dll");
    CHECK(transient && FreeLibrary(transient) && !GetModuleHandleA("libnotify_temp.dll"), 6);
    CHECK(SetEvent(go) && WaitForSingleObject(old, 5000) == WAIT_OBJECT_0, 7);
    HANDLE fresh = CreateThread(0, 0, worker, 0, 0, 0);
    CHECK(fresh && WaitForSingleObject(fresh, 5000) == WAIT_OBJECT_0, 8);
    DWORD code;
    CHECK(GetExitCodeThread(fresh, &code) && code == 42, 9);
    CHECK(notify_status() == 22 && dep_status() == 22 && dyn_status() == 12, 10);
    CloseHandle(old); CloseHandle(fresh); CloseHandle(ready); CloseHandle(go);
    const char *mode = GetCommandLineA();
    for (const char *p = mode; *p; ++p) if (*p == ' ') mode = p + 1;
    if (lstrcmpA(mode, "exit") == 0) ExitProcess(42);
    if (lstrcmpA(mode, "shutdown") == 0) {
        ready = CreateEventA(0, TRUE, FALSE, 0);
        CHECK(ready && CreateThread(0, 0, sleeper, 0, 0, 0), 11);
        CHECK(WaitForSingleObject(ready, 5000) == WAIT_OBJECT_0, 12);
        ExitProcess(42);
    }
    return 42;
}
