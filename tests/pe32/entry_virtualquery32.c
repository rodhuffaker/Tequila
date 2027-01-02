/* PE32 (32-bit) fixture for tequila-loader32's VirtualQuery/
 * VirtualQueryEx binding (a real MEMORY_BASIC_INFORMATION, confirmed
 * against Wine's dlls/ntdll/unix/virtual.c). Checks: querying a real
 * VirtualAlloc'd region's own base reports that same base as both
 * BaseAddress and AllocationBase, the real tracked size as
 * RegionSize, MEM_COMMIT/PAGE_READWRITE/MEM_PRIVATE; querying an
 * address in the *middle* of that region (not its base) still
 * reports the region's own base and full size, not the queried
 * address; querying after VirtualProtect to PAGE_READONLY reports
 * that new protection on both Protect and AllocationProtect (this
 * loader's own VirtualProtect never splits a tracked region); a
 * genuinely unmapped address (NULL) reports MEM_FREE/PAGE_NOACCESS/
 * a zero AllocationBase with some nonzero RegionSize; VirtualQueryEx
 * on GetCurrentProcess's own pseudo handle matches VirtualQuery
 * exactly, and on any other handle fails; and a dwLength too small
 * for the real struct fails too. Returns one of several distinct
 * sentinels naming exactly which step failed, or 0x600DF00D if every
 * step succeeded. */

__declspec(dllimport) void *__stdcall VirtualAlloc(
    void *, unsigned long, unsigned long, unsigned long);
__declspec(dllimport) int __stdcall VirtualFree(void *, unsigned long, unsigned long);
__declspec(dllimport) int __stdcall VirtualProtect(
    void *, unsigned long, unsigned long, unsigned long *);
__declspec(dllimport) unsigned long __stdcall VirtualQuery(
    const void *, void *, unsigned long);
__declspec(dllimport) unsigned long __stdcall VirtualQueryEx(
    void *, const void *, void *, unsigned long);
__declspec(dllimport) void *__stdcall GetCurrentProcess(void);

#define MEM_COMMIT 0x1000
#define MEM_RESERVE 0x2000
#define MEM_RELEASE 0x8000
#define MEM_FREE 0x10000
#define MEM_PRIVATE 0x20000
#define PAGE_NOACCESS 0x01
#define PAGE_READONLY 0x02
#define PAGE_READWRITE 0x04

struct mbi {
    void *base_address;
    void *allocation_base;
    unsigned long allocation_protect;
    unsigned long region_size;
    unsigned long state;
    unsigned long protect;
    unsigned long type;
};

unsigned entry(void) {
    unsigned char *mem = (unsigned char *)VirtualAlloc(
        0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!mem) return 0xDEAD0001;

    struct mbi info;
    if (VirtualQuery(mem, &info, sizeof(info)) != sizeof(info)) return 0xDEAD0002;
    if (info.base_address != mem || info.allocation_base != mem) return 0xDEAD0003;
    if (info.region_size != 4096) return 0xDEAD0004;
    if (info.state != MEM_COMMIT) return 0xDEAD0005;
    if (info.protect != PAGE_READWRITE || info.allocation_protect != PAGE_READWRITE)
        return 0xDEAD0006;
    if (info.type != MEM_PRIVATE) return 0xDEAD0007;

    /* Querying the middle of the region still reports the region's
     * own base, not the queried address. */
    struct mbi mid_info;
    if (VirtualQuery(mem + 100, &mid_info, sizeof(mid_info)) != sizeof(mid_info))
        return 0xDEAD0008;
    if (mid_info.base_address != mem || mid_info.region_size != 4096) return 0xDEAD0009;

    if (!VirtualProtect(mem, 4096, PAGE_READONLY, 0)) return 0xDEAD000A;
    struct mbi ro_info;
    if (VirtualQuery(mem, &ro_info, sizeof(ro_info)) != sizeof(ro_info)) return 0xDEAD000B;
    if (ro_info.protect != PAGE_READONLY || ro_info.allocation_protect != PAGE_READONLY)
        return 0xDEAD000C;
    if (!VirtualProtect(mem, 4096, PAGE_READWRITE, 0)) return 0xDEAD000D; /* for VirtualFree. */

    /* A genuinely unmapped address. */
    struct mbi free_info;
    if (VirtualQuery((void *)0, &free_info, sizeof(free_info)) != sizeof(free_info))
        return 0xDEAD000E;
    if (free_info.state != MEM_FREE) return 0xDEAD000F;
    if (free_info.protect != PAGE_NOACCESS) return 0xDEAD0010;
    if (free_info.allocation_base != 0 || free_info.allocation_protect != 0) return 0xDEAD0011;
    if (free_info.type != 0) return 0xDEAD0012;
    if (free_info.region_size == 0) return 0xDEAD0013;

    /* VirtualQueryEx: GetCurrentProcess's own pseudo handle matches
     * VirtualQuery exactly; any other handle fails. */
    struct mbi ex_info;
    if (VirtualQueryEx(GetCurrentProcess(), mem, &ex_info, sizeof(ex_info)) != sizeof(ex_info))
        return 0xDEAD0014;
    if (ex_info.base_address != mem || ex_info.protect != PAGE_READWRITE) return 0xDEAD0015;
    if (VirtualQueryEx((void *)0x1234, mem, &ex_info, sizeof(ex_info)) != 0) return 0xDEAD0016;

    /* A dwLength too small for the real struct fails. */
    if (VirtualQuery(mem, &info, sizeof(info) - 1) != 0) return 0xDEAD0017;

    if (!VirtualFree(mem, 0, MEM_RELEASE)) return 0xDEAD0018;

    return 0x600DF00D;
}
