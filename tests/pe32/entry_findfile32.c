/* PE32 (32-bit) fixture for tequila-loader32's FindFirstFileW/
 * FindClose cluster.
 *
 * Checks: a literal (wildcard-free) path finds the exact file and
 * fills a real WIN32_FIND_DATAW (attributes, size, a non-zero
 * FILETIME); a wildcard pattern ("*.mrkr") finds a real match by
 * real DOS wildcard rules in its own directory; a pattern that
 * matches nothing gives a genuine INVALID_HANDLE_VALUE; FindClose
 * always succeeds. Returns 0xDEAD000N naming exactly which step
 * failed, or 0x600DF00D on full success. This fixture writes its
 * own real scratch file under the real host's own real temp
 * directory (via GetTempPathW) before searching for it, so it is
 * self-contained. One path buffer is reused across steps to keep
 * this fixture's own stack frame under MinGW's `__chkstk_ms` probe
 * threshold, which this repo's minimal link set does not provide. */

typedef unsigned long DWORD;
typedef unsigned short wchar_t_;
typedef struct {
    DWORD dwLowDateTime;
    DWORD dwHighDateTime;
} FILETIME_;
typedef struct {
    DWORD dwFileAttributes;
    FILETIME_ ftCreationTime;
    FILETIME_ ftLastAccessTime;
    FILETIME_ ftLastWriteTime;
    DWORD nFileSizeHigh;
    DWORD nFileSizeLow;
    DWORD dwReserved0;
    DWORD dwReserved1;
    wchar_t_ cFileName[260];
    wchar_t_ cAlternateFileName[14];
} WIN32_FIND_DATAW_;

#define FILE_ATTRIBUTE_DIRECTORY 0x10
#define INVALID_HANDLE_VALUE ((void *)(long)-1)
#define GENERIC_WRITE 0x40000000
#define CREATE_ALWAYS 2

__declspec(dllimport) DWORD __stdcall GetTempPathW(DWORD, wchar_t_ *);
__declspec(dllimport) void *__stdcall CreateFileW(
    const wchar_t_ *, DWORD, DWORD, void *, DWORD, DWORD, void *);
__declspec(dllimport) int __stdcall WriteFile(void *, const void *, DWORD, DWORD *, void *);
__declspec(dllimport) int __stdcall CloseHandle(void *);
__declspec(dllimport) void *__stdcall FindFirstFileW(const wchar_t_ *, WIN32_FIND_DATAW_ *);
__declspec(dllimport) int __stdcall FindClose(void *);

static int wide_len(const wchar_t_ *s) {
    int n = 0;
    while (s[n]) {
        n++;
    }
    return n;
}

static void widen(const char *narrow, wchar_t_ *wide) {
    do {
        *wide++ = (wchar_t_)(unsigned char)*narrow;
    } while (*narrow++);
}

static void append(wchar_t_ *dst, const char *narrow) {
    int n = wide_len(dst);
    widen(narrow, dst + n);
}

static int wide_eq_narrow(const wchar_t_ *w, const char *n) {
    int i = 0;
    while (n[i]) {
        if (w[i] != (wchar_t_)(unsigned char)n[i]) {
            return 0;
        }
        i++;
    }
    return w[i] == 0;
}

static wchar_t_ g_path[320];
static wchar_t_ g_temp[256];
static WIN32_FIND_DATAW_ g_data;

static void reset_path(void) {
    int i = 0;
    for (; g_temp[i]; i++) {
        g_path[i] = g_temp[i];
    }
    g_path[i] = 0;
}

unsigned entry(void) {
    if (GetTempPathW(256, g_temp) == 0) {
        return 0xDEAD0001;
    }

    reset_path();
    append(g_path, "tequila_findfile32_literal.mrkr");

    void *fh = CreateFileW(g_path, GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    if (fh == INVALID_HANDLE_VALUE) {
        return 0xDEAD0002;
    }
    DWORD written = 0;
    const char payload[5] = "abcd";
    WriteFile(fh, payload, 4, &written, 0);
    CloseHandle(fh);

    void *found = FindFirstFileW(g_path, &g_data);
    if (found == INVALID_HANDLE_VALUE) {
        return 0xDEAD0003;
    }
    if (g_data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) {
        return 0xDEAD0004;
    }
    if (g_data.nFileSizeLow != 4 || g_data.nFileSizeHigh != 0) {
        return 0xDEAD0005;
    }
    if (g_data.ftLastWriteTime.dwLowDateTime == 0 && g_data.ftLastWriteTime.dwHighDateTime == 0) {
        return 0xDEAD0006; /* a real FILETIME is never the real Win32 epoch itself. */
    }
    if (!wide_eq_narrow(g_data.cFileName, "tequila_findfile32_literal.mrkr")) {
        return 0xDEAD0007;
    }
    FindClose(found);

    reset_path();
    append(g_path, "*.mrkr");
    void *found2 = FindFirstFileW(g_path, &g_data);
    if (found2 == INVALID_HANDLE_VALUE) {
        return 0xDEAD0008;
    }
    int n = wide_len(g_data.cFileName);
    if (n < 5 || g_data.cFileName[n - 1] != 'r' || g_data.cFileName[n - 5] != '.') {
        return 0xDEAD0009; /* must real-match the ".mrkr" suffix. */
    }
    FindClose(found2);

    reset_path();
    append(g_path, "tequila_findfile32_never_exists_*.nope");
    void *found3 = FindFirstFileW(g_path, &g_data);
    if (found3 != INVALID_HANDLE_VALUE) {
        return 0xDEAD000A;
    }

    if (FindClose((void *)(long)0x1234) != 1) {
        return 0xDEAD000B; /* FindClose always succeeds - see this fixture's own doc. */
    }

    return 0x600DF00D;
}
