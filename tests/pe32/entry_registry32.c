/* PE32 (32-bit) fixture for tequila-loader32's ADVAPI32.dll registry
 * bindings: RegOpenKeyExW/RegQueryValueExW/RegCloseKey - the real
 * installer's only three registry imports, all read-only. The Rust
 * test seeds HKEY_CURRENT_USER\Software\Tequila's "Version" (REG_SZ,
 * "1.0") before running this fixture. Checks: opening HKEY_CURRENT_USER
 * itself with an empty subkey name returns the same handle; opening a
 * key nobody seeded fails with ERROR_FILE_NOT_FOUND; opening the seeded
 * key succeeds; a NULL-destination query returns the real type and
 * size; a too-small buffer fails with ERROR_MORE_DATA but still reports
 * the real type and size; a correctly sized buffer succeeds and reads
 * back the real bytes; a missing value name under the same key fails
 * with ERROR_FILE_NOT_FOUND; closing a real handle twice fails the
 * second time with ERROR_INVALID_HANDLE; closing HKEY_CURRENT_USER
 * itself is a no-op success; closing a NULL handle fails with
 * ERROR_INVALID_HANDLE. Returns one of several distinct 0xDEAD000N
 * sentinels naming exactly which step failed, or 0x600DF00D if every
 * step succeeded. */

typedef unsigned short wchar_t_;
typedef void *HKEY_;
typedef HKEY_ *PHKEY_;
typedef unsigned long DWORD_;

#define HKEY_CURRENT_USER ((HKEY_)0x80000001)
#define ERROR_SUCCESS_ 0
#define ERROR_FILE_NOT_FOUND_ 2
#define ERROR_INVALID_HANDLE_ 6
#define ERROR_MORE_DATA_ 234
#define REG_SZ_ 1

__declspec(dllimport) long __stdcall RegOpenKeyExW(HKEY_, const wchar_t_ *, DWORD_, DWORD_, PHKEY_);
__declspec(dllimport) long __stdcall RegQueryValueExW(HKEY_, const wchar_t_ *, DWORD_ *, DWORD_ *,
                                                       unsigned char *, DWORD_ *);
__declspec(dllimport) long __stdcall RegCloseKey(HKEY_);

static const wchar_t_ SOFTWARE_TEQUILA[] = {
    'S', 'o', 'f', 't', 'w', 'a', 'r', 'e', '\\', 'T', 'e', 'q', 'u', 'i', 'l', 'a', 0
};
static const wchar_t_ NO_SUCH_KEY[] = { 'N', 'o', 'S', 'u', 'c', 'h', 'K', 'e', 'y', 0 };
static const wchar_t_ VERSION_NAME[] = { 'V', 'e', 'r', 's', 'i', 'o', 'n', 0 };
static const wchar_t_ NO_SUCH_VALUE[] = { 'N', 'o', 'S', 'u', 'c', 'h', 'V', 'a', 'l', 'u', 'e', 0 };

int entry(void) {
    HKEY_ same = 0;
    if (RegOpenKeyExW(HKEY_CURRENT_USER, 0, 0, 0, &same) != ERROR_SUCCESS_) return 0xDEAD0001;
    if (same != HKEY_CURRENT_USER) return 0xDEAD0002;

    HKEY_ missing = (HKEY_)0x1234;
    if (RegOpenKeyExW(HKEY_CURRENT_USER, NO_SUCH_KEY, 0, 0, &missing) != ERROR_FILE_NOT_FOUND_) {
        return 0xDEAD0003;
    }
    if (missing != 0) return 0xDEAD0004;

    HKEY_ tequila = 0;
    if (RegOpenKeyExW(HKEY_CURRENT_USER, SOFTWARE_TEQUILA, 0, 0, &tequila) != ERROR_SUCCESS_) {
        return 0xDEAD0005;
    }
    if (tequila == 0) return 0xDEAD0006;

    DWORD_ type = 0xFFFFFFFF;
    DWORD_ size = 0;
    if (RegQueryValueExW(tequila, VERSION_NAME, 0, &type, 0, &size) != ERROR_SUCCESS_) return 0xDEAD0007;
    if (type != REG_SZ_) return 0xDEAD0008;
    if (size != 8) return 0xDEAD0009; /* "1.0" as UTF-16, with its NUL: 4 units. */

    unsigned char small[2] = { 0, 0 };
    DWORD_ small_size = 2;
    type = 0xFFFFFFFF;
    if (RegQueryValueExW(tequila, VERSION_NAME, 0, &type, small, &small_size) != ERROR_MORE_DATA_) {
        return 0xDEAD000A;
    }
    if (small_size != 8 || type != REG_SZ_) return 0xDEAD000B;

    unsigned char buf[8] = { 0 };
    DWORD_ buf_size = 8;
    if (RegQueryValueExW(tequila, VERSION_NAME, 0, 0, buf, &buf_size) != ERROR_SUCCESS_) return 0xDEAD000C;
    if (buf_size != 8) return 0xDEAD000D;
    static const wchar_t_ expected[] = { '1', '.', '0', 0 };
    for (int i = 0; i < 4; i++) {
        wchar_t_ unit = (wchar_t_)(buf[i * 2] | (buf[i * 2 + 1] << 8));
        if (unit != expected[i]) return 0xDEAD000E;
    }

    if (RegQueryValueExW(tequila, NO_SUCH_VALUE, 0, 0, 0, 0) != ERROR_FILE_NOT_FOUND_) return 0xDEAD000F;

    if (RegCloseKey(tequila) != ERROR_SUCCESS_) return 0xDEAD0010;
    if (RegCloseKey(tequila) != ERROR_INVALID_HANDLE_) return 0xDEAD0011;
    if (RegCloseKey(HKEY_CURRENT_USER) != ERROR_SUCCESS_) return 0xDEAD0012;
    if (RegCloseKey(0) != ERROR_INVALID_HANDLE_) return 0xDEAD0013;

    return 0x600DF00D;
}
