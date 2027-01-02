/* PE32 (32-bit) fixture for tequila-loader32's
 * ConvertStringSecurityDescriptorToSecurityDescriptorW (ADVAPI32.dll)
 * binding.
 *
 * Checks: a real call succeeds and returns a 20-byte real
 * self-relative SECURITY_DESCRIPTOR (Revision 1, SE_SELF_RELATIVE set,
 * Owner/Group/Sacl/Dacl all 0 - see the binding's own doc for why the
 * real SDDL grammar itself is not decoded); the size out-parameter is
 * optional; an unsupported StringSDRevision fails; a NULL SDDL string
 * fails; LocalFree on the real result succeeds (the real documented
 * "LocalAlloc-backed" contract). Returns 0xDEAD000N naming exactly
 * which step failed, or 0x600DF00D on full success. */

typedef unsigned short wchar_t_;

__declspec(dllimport) int __stdcall ConvertStringSecurityDescriptorToSecurityDescriptorW(
    const wchar_t_ *, unsigned, void **, unsigned *);
__declspec(dllimport) void *__stdcall LocalFree(void *);

#define SE_SELF_RELATIVE 0x8000

static void widen(const char *narrow, wchar_t_ *wide) {
    do {
        *wide++ = (wchar_t_)(unsigned char)*narrow;
    } while (*narrow++);
}

unsigned entry(void) {
    wchar_t_ sddl[64];
    widen("D:PAI(A;;FA;;;WD)", sddl);

    void *sd = (void *)0xDEADBEEF;
    unsigned size = 0;
    if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, 1, &sd, &size)) {
        return 0xDEAD0001;
    }
    if (!sd || sd == (void *)0xDEADBEEF) {
        return 0xDEAD0002;
    }
    if (size != 20) {
        return 0xDEAD0003;
    }

    unsigned char *bytes = (unsigned char *)sd;
    if (bytes[0] != 1) {
        return 0xDEAD0004; /* Revision. */
    }
    unsigned short control = *(unsigned short *)(bytes + 2);
    if (!(control & SE_SELF_RELATIVE)) {
        return 0xDEAD0005;
    }
    for (int i = 4; i < 20; i++) {
        if (bytes[i] != 0) {
            return 0xDEAD0006; /* Owner/Group/Sacl/Dacl all absent. */
        }
    }

    if (LocalFree(sd) != (void *)0) {
        return 0xDEAD0007; /* real LocalFree's own documented success (NULL). */
    }

    /* The size out-parameter is genuinely optional. */
    sd = (void *)0;
    if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, 1, &sd, (void *)0)) {
        return 0xDEAD0008;
    }
    LocalFree(sd);

    /* An unsupported StringSDRevision fails. */
    sd = (void *)0;
    if (ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, 2, &sd, (void *)0)) {
        return 0xDEAD0009;
    }

    /* A NULL SDDL string fails. */
    sd = (void *)0;
    if (ConvertStringSecurityDescriptorToSecurityDescriptorW((void *)0, 1, &sd, (void *)0)) {
        return 0xDEAD000A;
    }

    return 0x600DF00D;
}
