/* PE32 (32-bit) fixture for tequila-loader32's GetVolumeInformationW
 * (KERNEL32.dll) binding.
 *
 * Checks: the volume name buffer comes back as an empty, NUL-
 * terminated string; the filesystem name buffer comes back "NTFS",
 * NUL-terminated; the reported maximum component length is the real
 * NTFS value 255; the reported filesystem flags include
 * FILE_CASE_SENSITIVE_SEARCH, FILE_CASE_PRESERVED_NAMES,
 * FILE_UNICODE_ON_DISK, and FILE_PERSISTENT_ACLS; a volume serial
 * number comes back nonzero; every output pointer may be NULL and the
 * call still succeeds; a too-small filesystem-name buffer fails.
 * Returns 0xDEAD000N naming exactly which step failed, or 0x600DF00D
 * on full success. */

typedef unsigned short wchar_t_;

__declspec(dllimport) int __stdcall GetVolumeInformationW(
    const wchar_t_ *, wchar_t_ *, unsigned, unsigned *, unsigned *,
    unsigned *, wchar_t_ *, unsigned);

#define FILE_CASE_SENSITIVE_SEARCH 0x00000001
#define FILE_CASE_PRESERVED_NAMES 0x00000002
#define FILE_UNICODE_ON_DISK 0x00000004
#define FILE_PERSISTENT_ACLS 0x00000008

unsigned entry(void) {
    wchar_t_ vol[16];
    wchar_t_ fs[16];
    unsigned serial = 0, max_component = 0, flags = 0;
    for (unsigned i = 0; i < 16; i++) {
        vol[i] = 0xDEAD;
        fs[i] = 0xDEAD;
    }

    if (!GetVolumeInformationW((void *)0, vol, 16, &serial, &max_component, &flags, fs, 16)) {
        return 0xDEAD0001;
    }
    if (vol[0] != 0) {
        return 0xDEAD0002; /* an empty, real NUL-terminated label. */
    }
    if (fs[0] != 'N' || fs[1] != 'T' || fs[2] != 'F' || fs[3] != 'S' || fs[4] != 0) {
        return 0xDEAD0003;
    }
    if (max_component != 255) {
        return 0xDEAD0004;
    }
    unsigned want = FILE_CASE_SENSITIVE_SEARCH | FILE_CASE_PRESERVED_NAMES |
                    FILE_UNICODE_ON_DISK | FILE_PERSISTENT_ACLS;
    if ((flags & want) != want) {
        return 0xDEAD0005;
    }
    if (serial == 0) {
        return 0xDEAD0006;
    }

    /* Every output pointer may genuinely be NULL. */
    if (!GetVolumeInformationW((void *)0, (void *)0, 0, (void *)0, (void *)0, (void *)0, (void *)0, 0)) {
        return 0xDEAD0007;
    }

    /* A filesystem-name buffer too small for "NTFS\0" (5 units) must fail. */
    for (unsigned i = 0; i < 16; i++) {
        fs[i] = 0xDEAD;
    }
    if (GetVolumeInformationW((void *)0, (void *)0, 0, (void *)0, (void *)0, (void *)0, fs, 4)) {
        return 0xDEAD0008;
    }

    return 0x600DF00D;
}
