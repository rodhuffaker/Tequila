#include <windows.h>
#include <commdlg.h>
#include <cderr.h>
#include <stddef.h>
_Static_assert(sizeof(PRINTDLGA) == 120 && sizeof(PRINTDLGW) == 120, "Win64 size");
_Static_assert(offsetof(PRINTDLGW, Flags) == 40 && offsetof(PRINTDLGW, hDevMode) == 16, "Win64 offsets");

static DWORD WINAPI worker(void *arg) {
    (void)arg;
    if (CommDlgExtendedError()) return 1;
    PRINTDLGW p = {0}; p.lStructSize = sizeof(p);
    if (PrintDlgW(&p) || CommDlgExtendedError() != PDERR_NODEVICES) return 2;
    return 0;
}

void entry(void) {
    PRINTDLGW p = {0}; p.lStructSize = sizeof(p); p.Flags = PD_RETURNDEFAULT;
    SetLastError(123);
    if (PrintDlgW(&p) || CommDlgExtendedError() != PDERR_NODEFAULTPRN || GetLastError() != 123) ExitProcess(1);
    if (p.lStructSize != sizeof(p) || p.Flags != PD_RETURNDEFAULT || p.hDevMode || p.hDevNames || p.hDC) ExitProcess(2);
    PRINTDLGA a = {0}; a.lStructSize = sizeof(a); a.Flags = PD_RETURNDEFAULT;
    if (PrintDlgA(&a) || CommDlgExtendedError() != PDERR_NODEFAULTPRN) ExitProcess(3);
    a.hDevNames = (HANDLE)1;
    if (PrintDlgA(&a) || CommDlgExtendedError() != PDERR_RETDEFFAILURE) ExitProcess(4);
    a.lStructSize = 1;
    if (PrintDlgA(&a) || CommDlgExtendedError() != CDERR_STRUCTSIZE) ExitProcess(5);
    if (PrintDlgW(NULL) || CommDlgExtendedError() != CDERR_INITIALIZATION) ExitProcess(6);
    void *page = VirtualAlloc(NULL, 4096, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
    if (!page || PrintDlgW(page) || CommDlgExtendedError() != CDERR_INITIALIZATION) ExitProcess(7);
    VirtualFree(page, 0, MEM_RELEASE);
    if (PrintDlgW(&p) || CommDlgExtendedError() != PDERR_NODEFAULTPRN) ExitProcess(8);
    HANDLE t = CreateThread(NULL, 0, worker, NULL, 0, NULL);
    DWORD code = 99;
    if (!t || WaitForSingleObject(t, INFINITE) != WAIT_OBJECT_0 || !GetExitCodeThread(t, &code) || code) ExitProcess(9);
    CloseHandle(t);
    if (CommDlgExtendedError() != PDERR_NODEFAULTPRN || CommDlgExtendedError() != PDERR_NODEFAULTPRN) ExitProcess(10);
    ExitProcess(42);
}
