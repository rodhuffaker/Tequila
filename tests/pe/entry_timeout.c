/* A guest blocked in an import: the CLI watchdog must retain prior events. */
#include <windows.h>
void entry(void) {
    SetLastError(123);
    Sleep(INFINITE);
    ExitProcess(1);
}
