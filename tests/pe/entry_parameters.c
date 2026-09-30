/* TQ77: direct startup-data reads using the toolchain's winternl layout. */
#include <windows.h>
#include <winternl.h>
#include <stddef.h>

_Static_assert(offsetof(PEB, ProcessParameters) == 0x20, "x64 PEB");
_Static_assert(offsetof(RTL_USER_PROCESS_PARAMETERS, ImagePathName) == 0x60, "image path");
_Static_assert(offsetof(RTL_USER_PROCESS_PARAMETERS, CommandLine) == 0x70, "command line");
_Static_assert(sizeof(UNICODE_STRING) == 16, "x64 counted string");
_Static_assert(offsetof(UNICODE_STRING, Buffer) == 8, "aligned buffer");

#define CHECK(c) do { if (!(c)) return __LINE__; } while (0)
static PRTL_USER_PROCESS_PARAMETERS main_parameters;

static PRTL_USER_PROCESS_PARAMETERS parameters(void) {
    PEB *peb;
    __asm__ volatile("movq %%gs:0x60, %0" : "=r"(peb));
    return peb->ProcessParameters;
}

static int valid(UNICODE_STRING *s) {
    if (!s->Buffer || (s->Length & 1) || s->MaximumLength < s->Length + 2)
        return 0;
    unsigned n = 0;
    while (n < s->MaximumLength / 2 && s->Buffer[n]) ++n;
    return n * 2 == s->Length;
}

static DWORD WINAPI worker(void *arg) {
    (void)arg;
    CHECK(parameters() == main_parameters);
    CHECK(valid(&parameters()->CommandLine));
    CHECK(lstrcmpW(parameters()->CommandLine.Buffer, GetCommandLineW()) == 0);
    return 0;
}

unsigned entry(void) {
    main_parameters = parameters();
    CHECK(main_parameters != 0);
    CHECK(valid(&main_parameters->ImagePathName));
    CHECK(valid(&main_parameters->CommandLine));
    CHECK(lstrcmpW(main_parameters->CommandLine.Buffer, GetCommandLineW()) == 0);
    WCHAR filename[1024];
    char ansi[1024], tiny_a[2] = { 1, 42 };
    WCHAR tiny[3] = { 1, 1, 42 };
    DWORD length = main_parameters->ImagePathName.Length / 2;
    if (length) {
        SetLastError(777);
        CHECK(GetModuleFileNameW(0, filename, 1024) == length);
        CHECK(GetLastError() == 777);
        CHECK(lstrcmpW(filename, main_parameters->ImagePathName.Buffer) == 0);
        CHECK(GetModuleFileNameW(GetModuleHandleW(0), filename, length + 1) == length);
        CHECK(GetModuleFileNameW(0, filename, length) == length);
        CHECK(filename[length - 1] == 0 && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
        CHECK(GetModuleFileNameW(0, tiny, 2) == 2);
        CHECK(tiny[0] == main_parameters->ImagePathName.Buffer[0] && tiny[1] == 0 && tiny[2] == 42);
        CHECK(GetModuleFileNameW(0, 0, 0) == 0 && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
        CHECK(GetModuleFileNameW(0, 0, 2) == 0);
        CHECK(GetModuleFileNameA(0, ansi, 1024) == (DWORD)lstrlenA(ansi));
        CHECK(GetModuleFileNameA(0, tiny_a, 1) == 1);
        CHECK(tiny_a[0] == 0 && tiny_a[1] == 42 && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    } else {
        CHECK(GetModuleFileNameW(0, filename, 1024) == 0);
        CHECK(GetLastError() == ERROR_MOD_NOT_FOUND);
    }
    CHECK(GetModuleFileNameW((HMODULE)0x1234, filename, 1024) == 0);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    /* A supplied image path must be a usable guest filename. With explicit
     * drives that do not cover the image, Tequila leaves the field empty. */
    if (main_parameters->ImagePathName.Length) {
        HANDLE file = CreateFileW(main_parameters->ImagePathName.Buffer,
            GENERIC_READ, FILE_SHARE_READ, 0, OPEN_EXISTING, 0, 0);
        CHECK(file != INVALID_HANDLE_VALUE);
        BYTE signature[2];
        DWORD read;
        CHECK(ReadFile(file, signature, 2, &read, 0));
        CHECK(read == 2 && signature[0] == 'M' && signature[1] == 'Z');
        CHECK(CloseHandle(file));
    }
    HANDLE thread = CreateThread(0, 0, worker, 0, 0, 0);
    CHECK(thread != 0);
    CHECK(WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0);
    DWORD result = 1;
    CHECK(GetExitCodeThread(thread, &result) && result == 0);
    CHECK(CloseHandle(thread));
    /* Raw UTF-16 lets the host test verify every byte, including surrogate
     * pairs and quoted arguments, without using Tequila's text formatter. */
    DWORD written;
    UNICODE_STRING *strings[] = { &main_parameters->ImagePathName, &main_parameters->CommandLine };
    for (unsigned i = 0; i < 2; ++i) {
        DWORD size = strings[i]->Length + 2;
        CHECK(WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), strings[i]->Buffer, size, &written, 0));
        CHECK(written == size);
    }
    return 0;
}
