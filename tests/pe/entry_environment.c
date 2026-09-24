/*
 * Exercises process environment variables through kernel32; exits with 0
 * if every check held, else 1 + the first that did not (see `check`), and
 * prints each failure to stderr. A fresh process starts with none set: no
 * synthesized PATH/TEMP/SystemRoot the way a real child process inherits
 * one (see docs/BEHAVIOR_LEDGER.md).
 */
#include <stdint.h>

typedef void *HANDLE;
typedef unsigned DWORD;
typedef int BOOL;

__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);

__declspec(dllimport) DWORD __stdcall GetEnvironmentVariableA(const char *name, char *buffer, DWORD size);
__declspec(dllimport) BOOL __stdcall SetEnvironmentVariableA(const char *name, const char *value);
/* No "A" suffix on the ANSI entry point: a real Windows-ism. */
__declspec(dllimport) char *__stdcall GetEnvironmentStrings(void);
__declspec(dllimport) BOOL __stdcall FreeEnvironmentStringsA(char *block);
__declspec(dllimport) DWORD __stdcall ExpandEnvironmentStringsA(const char *src, char *dst, DWORD size);

#define ERROR_INVALID_PARAMETER 87
#define ERROR_ENVVAR_NOT_FOUND 203

static DWORD first_failed = 0;
static void check(int ok, int n) {
    if (ok) return;
    if (!first_failed) first_failed = (DWORD)n + 1;
    char msg[] = "check NN failed\n";
    msg[6] = (char)('0' + n / 10);
    msg[7] = (char)('0' + n % 10);
    DWORD written;
    WriteFile(GetStdHandle((DWORD)-12), msg, sizeof msg - 1, &written, 0);
}

static int same(const char *a, const char *b, unsigned n) {
    for (unsigned i = 0; i < n; i++) if (a[i] != b[i]) return 0;
    return 1;
}

unsigned entry(void) {
    char buf[64];

    SetLastError(0);
    check(GetEnvironmentVariableA("NOPE", buf, sizeof buf) == 0 && GetLastError() == ERROR_ENVVAR_NOT_FOUND,
          0);

    check(SetEnvironmentVariableA("FOO", "bar"), 1);
    check(GetEnvironmentVariableA("FOO", buf, sizeof buf) == 3 && same(buf, "bar", 3), 2);
    check(GetEnvironmentVariableA("foo", buf, sizeof buf) == 3 && same(buf, "bar", 3), 3); /* case-insensitive */
    check(GetEnvironmentVariableA("FOO", buf, 2) == 4, 4); /* too small: size needed, with the terminator */

    check(SetEnvironmentVariableA("FOO", 0), 5); /* NULL value: delete */
    SetLastError(0);
    check(GetEnvironmentVariableA("FOO", buf, sizeof buf) == 0 && GetLastError() == ERROR_ENVVAR_NOT_FOUND,
          6);

    check(SetEnvironmentVariableA("A", "1") && SetEnvironmentVariableA("B", "2"), 7);
    char *block = GetEnvironmentStrings();
    check(block != 0, 8);
    /* Sorted by name: "A=1\0B=2\0", then whatever sorts later (only a
     * host-given PRESET, if any), then an empty string ending the block. */
    check(same(block, "A=1", 3) && block[3] == 0, 9);
    int later = 0;
    for (const char *p = block + 8; *p; later++) while (*p++) {}
    int preset = GetEnvironmentVariableA("PRESET", 0, 0) != 0;
    check(same(block + 4, "B=2", 3) && block[7] == 0 && later == preset, 10);
    check(FreeEnvironmentStringsA(block), 11);

    check(SetEnvironmentVariableA("GREETING", "Hello"), 12);
    check(ExpandEnvironmentStringsA("say %GREETING%!", buf, sizeof buf) == 11 &&
              same(buf, "say Hello!", 10) && buf[10] == 0,
          13);
    check(ExpandEnvironmentStringsA("%NOPE% stays", buf, sizeof buf) == 13 && same(buf, "%NOPE% stays", 12),
          14);
    check(ExpandEnvironmentStringsA("say %GREETING%!", buf, 3) == 11, 15); /* too small: size needed */

    /* Names are non-empty and contain no '=' (INFERRED; see the ledger). */
    SetLastError(0);
    check(!SetEnvironmentVariableA("", "x") && GetLastError() == ERROR_INVALID_PARAMETER, 16);
    SetLastError(0);
    check(!SetEnvironmentVariableA("A=B", "x") && GetLastError() == ERROR_INVALID_PARAMETER, 17);

    /* Only when the host gave it one (`tequila run --env PRESET=...`): a
     * starting variable is visible exactly as given. Unset is fine. */
    DWORD n = GetEnvironmentVariableA("PRESET", buf, sizeof buf);
    check(n == 0 || (n == 8 && same(buf, "from env", 8)), 18);

    ExitProcess(first_failed);
    return 0xFFFF;
}
