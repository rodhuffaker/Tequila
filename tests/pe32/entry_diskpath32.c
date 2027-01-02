/* PE32 (32-bit) fixture for tequila-loader32's disk/path-info
 * cluster: GetTempPathW, GetDriveTypeW, GetDiskFreeSpaceW, and
 * GetFullPathNameW.
 *
 * Checks: GetTempPathW's real buffer-size convention (too-small
 * returns the required length including its NUL) and a
 * slash-terminated real path; GetDriveTypeW's fixed DRIVE_FIXED
 * answer; GetDiskFreeSpaceW's real, non-zero free/total cluster
 * counts for the real current directory; GetFullPathNameW leaving
 * an already-absolute path's `.`/`..` components collapsed, joining
 * a relative one onto the real current directory, and pointing
 * lpFilePart just past the result's own last real separator.
 * Returns 0xDEAD000N naming exactly which step failed, or
 * 0x600DF00D on full success. */

typedef unsigned long DWORD;
typedef unsigned short wchar_t_;

__declspec(dllimport) DWORD __stdcall GetTempPathW(DWORD, wchar_t_ *);
__declspec(dllimport) unsigned __stdcall GetDriveTypeW(const wchar_t_ *);
__declspec(dllimport) int __stdcall GetDiskFreeSpaceW(
    const wchar_t_ *, DWORD *, DWORD *, DWORD *, DWORD *);
__declspec(dllimport) DWORD __stdcall GetFullPathNameW(
    const wchar_t_ *, DWORD, wchar_t_ *, wchar_t_ **);

#define DRIVE_FIXED 3

static void widen(const char *narrow, wchar_t_ *wide) {
    do {
        *wide++ = (wchar_t_)(unsigned char)*narrow;
    } while (*narrow++);
}

static int wide_len(const wchar_t_ *s) {
    int n = 0;
    while (s[n]) {
        n++;
    }
    return n;
}

static int wide_ends_with_slash(const wchar_t_ *s) {
    int n = wide_len(s);
    return n > 0 && s[n - 1] == '/';
}

unsigned entry(void) {
    wchar_t_ tiny[2];
    DWORD needed = GetTempPathW(2, tiny);
    if (needed <= 2) {
        return 0xDEAD0001; /* a real host temp path is always longer than this. */
    }

    wchar_t_ temp[512];
    DWORD got = GetTempPathW(512, temp);
    if (got == 0 || got != needed - 1) {
        return 0xDEAD0002;
    }
    if (!wide_ends_with_slash(temp)) {
        return 0xDEAD0003;
    }

    wchar_t_ root[2];
    widen("/", root);
    if (GetDriveTypeW(root) != DRIVE_FIXED) {
        return 0xDEAD0004;
    }
    if (GetDriveTypeW(0) != DRIVE_FIXED) {
        return 0xDEAD0005;
    }

    DWORD sectors_per_cluster = 0, bytes_per_sector = 0, free_clusters = 0, total_clusters = 0;
    if (!GetDiskFreeSpaceW(0, &sectors_per_cluster, &bytes_per_sector, &free_clusters, &total_clusters)) {
        return 0xDEAD0006;
    }
    if (sectors_per_cluster != 1 || bytes_per_sector == 0 || total_clusters == 0) {
        return 0xDEAD0007;
    }
    if (free_clusters > total_clusters) {
        return 0xDEAD0008;
    }

    wchar_t_ abs_in[32];
    widen("/one/two/../three/./four", abs_in);
    wchar_t_ abs_out[64];
    wchar_t_ *file_part = (wchar_t_ *)1;
    DWORD abs_len = GetFullPathNameW(abs_in, 64, abs_out, &file_part);
    wchar_t_ abs_expected[32];
    widen("/one/three/four", abs_expected);
    if (abs_len != (DWORD)wide_len(abs_expected)) {
        return 0xDEAD0009;
    }
    for (int i = 0; abs_expected[i]; i++) {
        if (abs_out[i] != abs_expected[i]) {
            return 0xDEAD000A;
        }
    }
    if (file_part != abs_out + 11) { /* just past the last real '/' in "/one/three/" */
        return 0xDEAD000B;
    }

    wchar_t_ rel_in[16];
    widen("relchild", rel_in);
    wchar_t_ rel_out[512];
    DWORD rel_len = GetFullPathNameW(rel_in, 512, rel_out, 0);
    if (rel_len == 0 || rel_out[0] != '/') {
        return 0xDEAD000C; /* a relative path must join onto a real absolute cwd. */
    }
    int found = 0;
    for (DWORD i = 0; i + 8 <= rel_len; i++) {
        wchar_t_ suffix_match = 1;
        const wchar_t_ *suffix = rel_out + i;
        const char *expect = "relchild";
        for (int j = 0; j < 8; j++) {
            if (suffix[j] != (wchar_t_)(unsigned char)expect[j]) {
                suffix_match = 0;
                break;
            }
        }
        if (suffix_match) {
            found = 1;
            break;
        }
    }
    if (!found) {
        return 0xDEAD000D;
    }

    return 0x600DF00D;
}
