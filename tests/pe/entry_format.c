#include <windows.h>
extern void *__cdecl __acrt_iob_func(unsigned index);
extern int __cdecl fprintf(void *stream, const char *format, ...);
extern int __cdecl vfprintf(void *stream, const char *format, char *args);
#define CHECK(x) do { if (!(x)) ExitProcess(__LINE__); } while (0)
/* Leave only the required shadow space below an inaccessible page.
 * Eager telemetry reads of nonexistent stack arguments fault here. */
extern int guarded_format(void *top, void *out, const void *fmt, void *fn);
__asm__(
    ".text\n"
    "guarded_format:\n"
    "push %r12\n"
    "mov %rsp, %r12\n"
    "mov %rcx, %rsp\n"
    "sub $32, %rsp\n"
    "mov %rdx, %rcx\n"
    "mov %r8, %rdx\n"
    "call *%r9\n"
    "mov %r12, %rsp\n"
    "pop %r12\n"
    "ret\n"
);
void entry(void) {
    char out[128];
    WCHAR wide[128];
    CHECK(wsprintfA(out, "plain%%") == 6);
    CHECK(lstrcmpA(out, "plain%") == 0);
    CHECK(wsprintfW(wide, L"plain%%") == 6);
    CHECK(lstrcmpW(wide, L"plain%") == 0);
    CHECK(wsprintfA(out, "%d %d %d %d", 1, 2, 3, 4) == 7);
    CHECK(lstrcmpA(out, "1 2 3 4") == 0);
    CHECK(wsprintfW(wide, L"%d %d %d %d", 1, 2, 3, 4) == 7);
    CHECK(lstrcmpW(wide, L"1 2 3 4") == 0);
    /* Import handlers also need space for their Rust call frames. */
    char *stack = VirtualAlloc(0, 0x101000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    DWORD old;
    CHECK(stack != 0);
    CHECK(VirtualProtect(stack + 0x100000, 4096, PAGE_NOACCESS, &old));
    CHECK(guarded_format(stack + 0x100000, out, "guarded", (void *)wsprintfA) == 7);
    CHECK(lstrcmpA(out, "guarded") == 0);
    CHECK(guarded_format(stack + 0x100000, wide, L"guarded", (void *)wsprintfW) == 7);
    CHECK(lstrcmpW(wide, L"guarded") == 0);
    void *out_stream = __acrt_iob_func(1);
    void *err_stream = __acrt_iob_func(2);
    CHECK(fprintf(out_stream, "%d %s %d %d\n", 1, "two", 3, 4) == 10);
    CHECK(fprintf(err_stream, "err:%04d\n", 7) == 9);
    CHECK(guarded_format(stack + 0x100000, out_stream, "guarded%%\n", (void *)fprintf) == 9);
    CHECK(fprintf(__acrt_iob_func(0), "invalid") < 0);
    /* The third conversion asks for a stack slot inside PAGE_NOACCESS.
     * Failure must not print a partly formatted line. */
    CHECK(guarded_format(stack + 0x100000, out_stream, "%d %d %d", (void *)fprintf) < 0);
    CHECK(vfprintf(out_stream, "%d", stack + 0x100000) < 0);
    CHECK(VirtualFree(stack, 0, MEM_RELEASE));
    ExitProcess(0);
}
