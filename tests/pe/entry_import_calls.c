/*
 * Calls two imports so the runtime's import binding is exercised through a
 * real MinGW-linked IAT: GetTickCount (no arguments) and CreateFileA (seven
 * arguments: four in registers, three on the stack). The tests bind
 * arbitrary behaviors to them; what they mean on Windows is irrelevant.
 */
#include <stdint.h>

__declspec(dllimport) unsigned __stdcall GetTickCount(void);
__declspec(dllimport) void *__stdcall CreateFileA(const char *name, unsigned access,
                                                  unsigned share, void *security,
                                                  unsigned disposition, unsigned flags,
                                                  void *template_file);

unsigned entry(void) {
    unsigned tick = GetTickCount();
    void *handle = CreateFileA((const char *)1, 2, 3, (void *)4, 5, 6, (void *)7);
    return tick + (unsigned)(uintptr_t)handle;
}
