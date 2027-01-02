/* PE32 (32-bit) fixture for tequila-loader32's VerSetConditionMask
 * (KERNEL32.dll) binding.
 *
 * Checks: setting a single condition for each of the eight real
 * VER_* type masks packs it at the real, documented bit position
 * (VER_MINORVERSION at bit 0, ..., VER_PRODUCT_TYPE at bit 21);
 * chaining two calls (VerSetConditionMask's own real, intended usage
 * pattern - building a mask up one field at a time) ORs both into the
 * same real 64-bit mask without disturbing the other's bits; an
 * unrecognized type mask leaves the condition mask entirely
 * unchanged. Returns 0xDEAD000N naming exactly which step failed, or
 * 0x600DF00D on full success. */

typedef unsigned long long ULONGLONG;

__declspec(dllimport) ULONGLONG __stdcall VerSetConditionMask(ULONGLONG, unsigned long, unsigned char);

#define VER_MINORVERSION 0x0000001
#define VER_MAJORVERSION 0x0000002
#define VER_BUILDNUMBER 0x0000004
#define VER_PLATFORMID 0x0000008
#define VER_SERVICEPACKMINOR 0x0000010
#define VER_SERVICEPACKMAJOR 0x0000020
#define VER_SUITENAME 0x0000040
#define VER_PRODUCT_TYPE 0x0000080

#define VER_GREATER_EQUAL 3

unsigned entry(void) {
    if (VerSetConditionMask(0, VER_MINORVERSION, VER_GREATER_EQUAL) != 3ULL) {
        return 0xDEAD0001;
    }
    if (VerSetConditionMask(0, VER_MAJORVERSION, VER_GREATER_EQUAL) != (3ULL << 3)) {
        return 0xDEAD0002;
    }
    if (VerSetConditionMask(0, VER_BUILDNUMBER, VER_GREATER_EQUAL) != (3ULL << 6)) {
        return 0xDEAD0003;
    }
    if (VerSetConditionMask(0, VER_PLATFORMID, VER_GREATER_EQUAL) != (3ULL << 9)) {
        return 0xDEAD0004;
    }
    if (VerSetConditionMask(0, VER_SERVICEPACKMINOR, VER_GREATER_EQUAL) != (3ULL << 12)) {
        return 0xDEAD0005;
    }
    if (VerSetConditionMask(0, VER_SERVICEPACKMAJOR, VER_GREATER_EQUAL) != (3ULL << 15)) {
        return 0xDEAD0006;
    }
    if (VerSetConditionMask(0, VER_SUITENAME, VER_GREATER_EQUAL) != (3ULL << 18)) {
        return 0xDEAD0007;
    }
    if (VerSetConditionMask(0, VER_PRODUCT_TYPE, VER_GREATER_EQUAL) != (3ULL << 21)) {
        return 0xDEAD0008;
    }

    /* Chaining two calls ORs both into the same real mask. */
    ULONGLONG mask = VerSetConditionMask(0, VER_MAJORVERSION, VER_GREATER_EQUAL);
    mask = VerSetConditionMask(mask, VER_MINORVERSION, VER_GREATER_EQUAL);
    if (mask != ((3ULL << 3) | 3ULL)) {
        return 0xDEAD0009;
    }

    /* An unrecognized type mask leaves the condition mask unchanged. */
    if (VerSetConditionMask(0x1234, 0, VER_GREATER_EQUAL) != 0x1234ULL) {
        return 0xDEAD000A;
    }

    return 0x600DF00D;
}
