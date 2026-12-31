/* PE32 (32-bit) fixture for tequila-loader32's VirtualAlloc/
 * VirtualFree and GetProcessHeap/HeapAlloc/HeapFree binding - the
 * first imports a real guest's own CRT allocator would actually
 * depend on. Writes at both the first and last byte of a full
 * VirtualAlloc'd page (proving the whole requested size is really
 * usable, not just a token few bytes), round-trips a HeapAlloc'd
 * value, and frees both - returning one of several distinct
 * sentinels so a test can tell exactly which step failed, if any. */
__declspec(dllimport) void *__stdcall VirtualAlloc(
    void *lpAddress,
    unsigned long dwSize,
    unsigned long flAllocationType,
    unsigned long flProtect);
__declspec(dllimport) int __stdcall VirtualFree(
    void *lpAddress,
    unsigned long dwSize,
    unsigned long dwFreeType);
__declspec(dllimport) void *__stdcall GetProcessHeap(void);
__declspec(dllimport) void *__stdcall HeapAlloc(
    void *hHeap,
    unsigned long dwFlags,
    unsigned long dwBytes);
__declspec(dllimport) int __stdcall HeapFree(
    void *hHeap,
    unsigned long dwFlags,
    void *lpMem);

#define MEM_COMMIT 0x1000
#define MEM_RESERVE 0x2000
#define MEM_RELEASE 0x8000
#define PAGE_READWRITE 0x04

unsigned entry(void) {
    unsigned char *mem = (unsigned char *)VirtualAlloc(
        0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!mem) {
        return 0xDEAD0001;
    }
    mem[0] = 0xAB;
    mem[4095] = 0xCD;
    unsigned char first = mem[0];
    unsigned char last = mem[4095];
    if (!VirtualFree(mem, 0, MEM_RELEASE)) {
        return 0xDEAD0002;
    }

    void *heap = GetProcessHeap();
    if (!heap) {
        return 0xDEAD0003;
    }
    unsigned int *n = (unsigned int *)HeapAlloc(heap, 0, sizeof(unsigned int));
    if (!n) {
        return 0xDEAD0004;
    }
    *n = 0x1234;
    unsigned int value = *n;
    if (!HeapFree(heap, 0, n)) {
        return 0xDEAD0005;
    }

    if (first != 0xAB || last != 0xCD) {
        return 0xDEAD0006;
    }
    if (value != 0x1234) {
        return 0xDEAD0007;
    }
    return 0x600DF00D;
}
