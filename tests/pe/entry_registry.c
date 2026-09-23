/*
 * Exercises the registry (advapi32) through kernel32's standard streams
 * for diagnostics; exits with 0 if every check held, else 1 + the first
 * that did not (see `check`), and prints each failure to stderr. Registry
 * functions return their Windows error code directly (LSTATUS), not a
 * BOOL plus GetLastError, so the checks below compare return values.
 */
#include <stdint.h>

typedef void *HANDLE;
typedef unsigned DWORD;
typedef long LSTATUS;
typedef HANDLE HKEY;
typedef int BOOL;

__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);

__declspec(dllimport) LSTATUS __stdcall RegOpenKeyExA(HKEY hKey, const char *lpSubKey, DWORD ulOptions,
                                                       DWORD samDesired, HKEY *phkResult);
__declspec(dllimport) LSTATUS __stdcall RegCreateKeyExA(HKEY hKey, const char *lpSubKey, DWORD Reserved,
                                                         char *lpClass, DWORD dwOptions, DWORD samDesired,
                                                         void *lpSecurityAttributes, HKEY *phkResult,
                                                         DWORD *lpdwDisposition);
__declspec(dllimport) LSTATUS __stdcall RegCloseKey(HKEY hKey);
__declspec(dllimport) LSTATUS __stdcall RegQueryValueExA(HKEY hKey, const char *lpValueName, DWORD *lpReserved,
                                                          DWORD *lpType, unsigned char *lpData, DWORD *lpcbData);
__declspec(dllimport) LSTATUS __stdcall RegSetValueExA(HKEY hKey, const char *lpValueName, DWORD Reserved,
                                                        DWORD dwType, const unsigned char *lpData, DWORD cbData);
__declspec(dllimport) LSTATUS __stdcall RegDeleteValueA(HKEY hKey, const char *lpValueName);
__declspec(dllimport) LSTATUS __stdcall RegDeleteKeyA(HKEY hKey, const char *lpSubKey);

#define HKEY_CURRENT_USER ((HKEY)(uintptr_t)0x80000001)
#define KEY_ALL_ACCESS 0xF003Fu
#define REG_SZ 1
#define REG_DWORD 4
#define REG_CREATED_NEW_KEY 1
#define REG_OPENED_EXISTING_KEY 2
#define ERROR_FILE_NOT_FOUND 2
#define ERROR_ACCESS_DENIED 5
#define ERROR_MORE_DATA 234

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
    HKEY missing = 0;
    check(RegOpenKeyExA(HKEY_CURRENT_USER, "Software\\NoSuchTequilaApp", 0, KEY_ALL_ACCESS, &missing)
              == ERROR_FILE_NOT_FOUND,
          0);

    HKEY h1 = 0;
    DWORD disposition = 0;
    check(RegCreateKeyExA(HKEY_CURRENT_USER, "Software\\TequilaTest", 0, 0, 0, KEY_ALL_ACCESS, 0, &h1,
                           &disposition)
                  == 0 &&
              h1 != 0 && disposition == REG_CREATED_NEW_KEY,
          1);

    HKEY h2 = 0;
    check(RegCreateKeyExA(HKEY_CURRENT_USER, "Software\\TequilaTest", 0, 0, 0, KEY_ALL_ACCESS, 0, &h2,
                           &disposition)
                  == 0 &&
              disposition == REG_OPENED_EXISTING_KEY,
          2);

    check(RegSetValueExA(h1, "Name", 0, REG_SZ, (const unsigned char *)"hello", 6) == 0, 3);

    char buf[64];
    DWORD type = 0, size = sizeof buf;
    check(RegQueryValueExA(h1, "Name", 0, &type, (unsigned char *)buf, &size) == 0 && type == REG_SZ &&
              size == 6 && same(buf, "hello", 6),
          4);

    /* h2 is a second handle on the same key: it sees what h1 set. */
    size = sizeof buf;
    check(RegQueryValueExA(h2, "Name", 0, 0, (unsigned char *)buf, &size) == 0 && size == 6 &&
              same(buf, "hello", 6),
          5);

    DWORD count = 42;
    check(RegSetValueExA(h1, "Count", 0, REG_DWORD, (const unsigned char *)&count, 4) == 0, 6);
    DWORD got = 0;
    size = 4;
    check(RegQueryValueExA(h1, "Count", 0, &type, (unsigned char *)&got, &size) == 0 && type == REG_DWORD &&
              size == 4 && got == 42,
          7);

    /* A buffer too small: ERROR_MORE_DATA, and the size needed is reported. */
    size = 2;
    check(RegQueryValueExA(h1, "Name", 0, 0, (unsigned char *)buf, &size) == ERROR_MORE_DATA && size == 6, 8);

    /* lpData NULL: only the size is reported, nothing copied, still success. */
    size = 0;
    check(RegQueryValueExA(h1, "Name", 0, &type, 0, &size) == 0 && size == 6 && type == REG_SZ, 9);

    check(RegQueryValueExA(h1, "NoSuchValue", 0, 0, 0, 0) == ERROR_FILE_NOT_FOUND, 10);

    check(RegDeleteValueA(h1, "Count") == 0, 11);
    check(RegQueryValueExA(h1, "Count", 0, 0, 0, 0) == ERROR_FILE_NOT_FOUND, 12);

    HKEY sub = 0;
    check(RegCreateKeyExA(h1, "Sub", 0, 0, 0, KEY_ALL_ACCESS, 0, &sub, 0) == 0, 13);
    check(RegDeleteKeyA(HKEY_CURRENT_USER, "Software\\TequilaTest") == ERROR_ACCESS_DENIED, 14);
    check(RegDeleteKeyA(h1, "Sub") == 0, 15);
    check(RegDeleteKeyA(HKEY_CURRENT_USER, "Software\\TequilaTest") == 0, 16);
    check(RegOpenKeyExA(HKEY_CURRENT_USER, "Software\\TequilaTest", 0, KEY_ALL_ACCESS, &missing)
              == ERROR_FILE_NOT_FOUND,
          17);

    check(RegCloseKey(h1) == 0, 18);
    check(RegCloseKey(h2) == 0, 19);
    check(RegCloseKey(HKEY_CURRENT_USER) == 0, 20); /* a predefined root: harmless */

    ExitProcess(first_failed);
    return 0xFFFF;
}
