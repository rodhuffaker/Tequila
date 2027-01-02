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
 * values both); LookupPrivilegeValueW resolves a real well-known
 * privilege name to its real, fixed LUID (case-insensitively) and
 * genuinely fails on a name that isn't one; AdjustTokenPrivileges
 * succeeds given that real LUID; ConvertSidToStringSidW formats both
 * real SIDs into their real "S-1-5-..." text form, freed back through
 * the real LocalFree. Returns 0xDEAD000N naming exactly which step
 * failed,
 * 0x600DAD01 if the Administrators SID was found among the real
 * groups, or 0x600DAD00 if none were - the caller (which knows the
 * real host's own actual privilege level) decides which of the two
 * successes was the right one. */

typedef unsigned long DWORD;
typedef void *HANDLE;
typedef unsigned char BYTE;
typedef unsigned short wchar_t_;
typedef struct {
    BYTE Value[6];
} SID_IDENTIFIER_AUTHORITY;
typedef struct {
    DWORD LowPart;
    long HighPart;
} LUID;
typedef struct {
    LUID Luid;
    DWORD Attributes;
} LUID_AND_ATTRIBUTES;
typedef struct {
    DWORD PrivilegeCount;
    LUID_AND_ATTRIBUTES Privileges[1];
} TOKEN_PRIVILEGES;

__declspec(dllimport) int __stdcall OpenProcessToken(HANDLE, DWORD, HANDLE *);
__declspec(dllimport) int __stdcall OpenThreadToken(HANDLE, DWORD, int, HANDLE *);
__declspec(dllimport) int __stdcall GetTokenInformation(HANDLE, DWORD, void *, DWORD, DWORD *);
__declspec(dllimport) int __stdcall AllocateAndInitializeSid(
    SID_IDENTIFIER_AUTHORITY *, BYTE, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, void **);
__declspec(dllimport) void *__stdcall FreeSid(void *);
__declspec(dllimport) int __stdcall EqualSid(void *, void *);
__declspec(dllimport) int __stdcall LookupPrivilegeValueW(const wchar_t_ *, const wchar_t_ *, LUID *);
__declspec(dllimport) int __stdcall AdjustTokenPrivileges(
    HANDLE, int, TOKEN_PRIVILEGES *, DWORD, TOKEN_PRIVILEGES *, DWORD *);
__declspec(dllimport) int __stdcall ConvertSidToStringSidW(void *, wchar_t_ **);
__declspec(dllimport) void *__stdcall LocalFree(void *);

#define TOKEN_QUERY 0x0008
#define TOKEN_GROUPS 2
#define SECURITY_BUILTIN_DOMAIN_RID 32
#define DOMAIN_ALIAS_RID_ADMINS 544
#define SECURITY_LOCAL_SYSTEM_RID 18
#define SE_PRIVILEGE_ENABLED 0x00000002
#define SE_SHUTDOWN_PRIVILEGE 19

static const SID_IDENTIFIER_AUTHORITY nt_authority = {{0, 0, 0, 0, 0, 5}};

static void widen(const char *narrow, wchar_t_ *wide) {
    do {
        *wide++ = (wchar_t_)(unsigned char)*narrow;
    } while (*narrow++);
}

static int wide_eq(const wchar_t_ *a, const wchar_t_ *b) {
    while (*a && *a == *b) {
        a++;
        b++;
    }
    return *a == *b;
}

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

    wchar_t_ *admin_str = 0;
    if (!ConvertSidToStringSidW(admin_sid, &admin_str) || !admin_str) {
        return 0xDEAD0011;
    }
    wchar_t_ expected_admin_str[16];
    widen("S-1-5-32-544", expected_admin_str);
    if (!wide_eq(admin_str, expected_admin_str)) {
        return 0xDEAD0012;
    }
    LocalFree(admin_str);

    wchar_t_ *other_str = 0;
    if (!ConvertSidToStringSidW(other_sid, &other_str) || !other_str) {
        return 0xDEAD0013;
    }
    wchar_t_ expected_other_str[16];
    widen("S-1-5-18", expected_other_str);
    if (!wide_eq(other_str, expected_other_str)) {
        return 0xDEAD0014;
    }
    LocalFree(other_str);

    FreeSid(admin_sid);
    FreeSid(other_sid);

    if (found_admin && group_count != 1) {
        return 0xDEAD000B; /* inconsistent: found it, but not in the one group reported. */
    }
    if (!found_admin && group_count != 0) {
        return 0xDEAD000C; /* inconsistent: a group was reported but it wasn't Administrators. */
    }

    wchar_t_ shutdown_name[32];
    widen("SeShutdownPrivilege", shutdown_name);
    LUID shutdown_luid = {0, 0};
    if (!LookupPrivilegeValueW(0, shutdown_name, &shutdown_luid) ||
        shutdown_luid.LowPart != SE_SHUTDOWN_PRIVILEGE || shutdown_luid.HighPart != 0) {
        return 0xDEAD000D;
    }

    wchar_t_ shutdown_name_mixed_case[32];
    widen("sEsHUTDOWNpRIVILEGE", shutdown_name_mixed_case);
    LUID shutdown_luid_ci = {0, 0};
    if (!LookupPrivilegeValueW(0, shutdown_name_mixed_case, &shutdown_luid_ci) ||
        shutdown_luid_ci.LowPart != SE_SHUTDOWN_PRIVILEGE) {
        return 0xDEAD000E; /* case-insensitive, matching real Windows's own wcsicmp. */
    }

    wchar_t_ bogus_name[32];
    widen("SeNotARealPrivilege", bogus_name);
    LUID bogus_luid = {0, 0};
    if (LookupPrivilegeValueW(0, bogus_name, &bogus_luid)) {
        return 0xDEAD000F; /* a made-up name must never resolve. */
    }

    TOKEN_PRIVILEGES new_privs;
    new_privs.PrivilegeCount = 1;
    new_privs.Privileges[0].Luid = shutdown_luid;
    new_privs.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
    DWORD ret_len = 0xCCCCCCCC;
    if (!AdjustTokenPrivileges(hToken, 0, &new_privs, sizeof(new_privs), 0, &ret_len)) {
        return 0xDEAD0010;
    }

    return found_admin ? 0x600DAD01 : 0x600DAD00;
}
