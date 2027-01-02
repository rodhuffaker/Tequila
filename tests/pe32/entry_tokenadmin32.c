/* PE32 (32-bit) fixture for tequila-loader32's ADVAPI32.dll admin-check
 * cluster: OpenProcessToken/OpenThreadToken/GetTokenInformation/
 * AllocateAndInitializeSid/EqualSid/FreeSid - the classic
 * pre-CheckTokenMembership pattern: open the process's own token,
 * list its real TokenGroups, build the well-known
 * BUILTIN\Administrators SID by hand, and check it against each
 * listed group.
 *
 * Checks: OpenProcessToken succeeds; OpenThreadToken genuinely fails
 * (this loader's one real thread never impersonates, so it has no
 * token of its own either); GetTokenInformation's real buffer-size
 * query convention (a NULL/too-small destination reports the real
 * needed size without writing data); the real TokenGroups array this
 * loader reports is internally consistent with whether its own
 * Administrators SID is actually found among the listed groups;
 * EqualSid is reflexive (a SID always equals itself) and correctly
 * rejects a different real SID (different subauthority count and
 * values both). Returns 0xDEAD000N naming exactly which step failed,
 * 0x600DAD01 if the Administrators SID was found among the real
 * groups, or 0x600DAD00 if none were - the caller (which knows the
 * real host's own actual privilege level) decides which of the two
 * successes was the right one. */

typedef unsigned long DWORD;
typedef void *HANDLE;
typedef unsigned char BYTE;
typedef struct {
    BYTE Value[6];
} SID_IDENTIFIER_AUTHORITY;

__declspec(dllimport) int __stdcall OpenProcessToken(HANDLE, DWORD, HANDLE *);
__declspec(dllimport) int __stdcall OpenThreadToken(HANDLE, DWORD, int, HANDLE *);
__declspec(dllimport) int __stdcall GetTokenInformation(HANDLE, DWORD, void *, DWORD, DWORD *);
__declspec(dllimport) int __stdcall AllocateAndInitializeSid(
    SID_IDENTIFIER_AUTHORITY *, BYTE, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, void **);
__declspec(dllimport) void *__stdcall FreeSid(void *);
__declspec(dllimport) int __stdcall EqualSid(void *, void *);

#define TOKEN_QUERY 0x0008
#define TOKEN_GROUPS 2
#define SECURITY_BUILTIN_DOMAIN_RID 32
#define DOMAIN_ALIAS_RID_ADMINS 544
#define SECURITY_LOCAL_SYSTEM_RID 18

static const SID_IDENTIFIER_AUTHORITY nt_authority = {{0, 0, 0, 0, 0, 5}};

unsigned entry(void) {
    HANDLE hToken = 0;
    if (!OpenProcessToken((HANDLE)(long)-1, TOKEN_QUERY, &hToken) || !hToken) {
        return 0xDEAD0001;
    }

    HANDLE hThreadToken = (HANDLE)(long)1; /* poison: must stay untouched on failure. */
    if (OpenThreadToken((HANDLE)(long)-2, TOKEN_QUERY, 0, &hThreadToken)) {
        return 0xDEAD0002;
    }

    DWORD needed = 0;
    if (GetTokenInformation(hToken, TOKEN_GROUPS, 0, 0, &needed) || needed < 4) {
        return 0xDEAD0003;
    }

    unsigned char buf[64];
    for (unsigned i = 0; i < sizeof(buf); i++) {
        buf[i] = 0xCC; /* poison, to catch an under-write. */
    }
    if (needed > sizeof(buf)) {
        return 0xDEAD0004;
    }
    DWORD written = 0;
    if (!GetTokenInformation(hToken, TOKEN_GROUPS, buf, sizeof(buf), &written) || written != needed) {
        return 0xDEAD0005;
    }
    DWORD group_count = *(DWORD *)buf;
    if (group_count > 1) {
        return 0xDEAD0006; /* this loader only ever reports zero or one group. */
    }

    void *admin_sid = 0;
    if (!AllocateAndInitializeSid((SID_IDENTIFIER_AUTHORITY *)&nt_authority, 2, SECURITY_BUILTIN_DOMAIN_RID,
                                   DOMAIN_ALIAS_RID_ADMINS, 0, 0, 0, 0, 0, 0, &admin_sid) ||
        !admin_sid) {
        return 0xDEAD0007;
    }
    void *other_sid = 0;
    if (!AllocateAndInitializeSid((SID_IDENTIFIER_AUTHORITY *)&nt_authority, 1, SECURITY_LOCAL_SYSTEM_RID, 0,
                                   0, 0, 0, 0, 0, 0, &other_sid) ||
        !other_sid) {
        return 0xDEAD0008;
    }

    if (!EqualSid(admin_sid, admin_sid)) {
        return 0xDEAD0009; /* reflexive: a SID always equals itself. */
    }
    if (EqualSid(admin_sid, other_sid)) {
        return 0xDEAD000A; /* different subauthority count AND values: never equal. */
    }

    int found_admin = 0;
    unsigned char *groups = buf + 4;
    for (DWORD i = 0; i < group_count; i++) {
        void *sid = *(void **)(groups + i * 8);
        if (EqualSid(sid, admin_sid)) {
            found_admin = 1;
        }
    }

    FreeSid(admin_sid);
    FreeSid(other_sid);

    if (found_admin && group_count != 1) {
        return 0xDEAD000B; /* inconsistent: found it, but not in the one group reported. */
    }
    if (!found_admin && group_count != 0) {
        return 0xDEAD000C; /* inconsistent: a group was reported but it wasn't Administrators. */
    }

    return found_admin ? 0x600DAD01 : 0x600DAD00;
}
