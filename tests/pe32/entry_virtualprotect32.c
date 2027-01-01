/* PE32 (32-bit) fixture for tequila-loader32's VirtualProtect binding
 * (a real mprotect32 on a tracked VirtualAlloc mapping, confirmed
 * against Wine's dlls/kernelbase/memory.c: VirtualProtect is a real,
 * thin wrapper, same as real Windows). Checks: protecting a real
 * VirtualAlloc'd page to PAGE_READONLY reports the real previous
 * protection (PAGE_READWRITE) through lpflOldProtect, and the
 * region's own real data survives the protection change unmodified;
 * protecting back to PAGE_READWRITE (to leave the page safely
 * writable for VirtualFree) succeeds and reports PAGE_READONLY as
 * the old value; a request larger than the tracked region's own real
 * size fails; and an address this loader never handed out fails too.
 * Returns one of several distinct sentinels naming exactly which step
 * failed, or 0x600DF00D if every step succeeded. */

__declspec(dllimport) void *__stdcall VirtualAlloc(
    void *, unsigned long, unsigned long, unsigned long);
__declspec(dllimport) int __stdcall VirtualFree(void *, unsigned long, unsigned long);
__declspec(dllimport) int __stdcall VirtualProtect(
    void *, unsigned long, unsigned long, unsigned long *);

#define MEM_COMMIT 0x1000
#define MEM_RESERVE 0x2000
#define MEM_RELEASE 0x8000
#define PAGE_READONLY 0x02
#define PAGE_READWRITE 0x04

unsigned entry(void) {
    unsigned char *mem = (unsigned char *)VirtualAlloc(
        0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!mem) return 0xDEAD0001;
    mem[0] = 0x11;
    mem[4095] = 0x22;

    unsigned long old_protect = 0xFFFFFFFF;
    if (!VirtualProtect(mem, 4096, PAGE_READONLY, &old_protect)) return 0xDEAD0002;
    if (old_protect != PAGE_READWRITE) return 0xDEAD0003;
    if (mem[0] != 0x11 || mem[4095] != 0x22) return 0xDEAD0004; /* data preserved. */

    old_protect = 0xFFFFFFFF;
    if (!VirtualProtect(mem, 4096, PAGE_READWRITE, &old_protect)) return 0xDEAD0005;
    if (old_protect != PAGE_READONLY) return 0xDEAD0006;

    if (VirtualProtect(mem, 4097, PAGE_READONLY, 0)) return 0xDEAD0007;
    if (VirtualProtect((void *)0x1234, 4096, PAGE_READONLY, 0)) return 0xDEAD0008;

    if (!VirtualFree(mem, 0, MEM_RELEASE)) return 0xDEAD0009;

    return 0x600DF00D;
}
