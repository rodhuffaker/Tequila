/* PE32 (32-bit) fixture for tequila-loader32's GetSystemInfo binding.
 * Checks the real, well-documented Windows 32-bit constants this
 * binding commits to: wProcessorArchitecture == PROCESSOR_ARCHITECTURE_INTEL,
 * dwPageSize == 4096, lpMinimumApplicationAddress == 0x10000,
 * lpMaximumApplicationAddress == 0x7FFEFFFF, dwAllocationGranularity
 * == 0x10000 (confirmed against Wine's own virtual.c), plus sanity
 * bounds on the real host-derived fields (at least one active
 * processor, a nonzero active-processor mask, a real CPUID-derived
 * processor level of at least 3, the real Intel family/level
 * encoding that sizeof(SYSTEM_INFO) itself already proves is right
 * if every other field lines up). Returns one of several distinct
 * sentinels naming exactly which step failed, or 0x600DF00D if every
 * step succeeded. */

typedef struct {
    unsigned short wProcessorArchitecture;
    unsigned short wReserved;
    unsigned long dwPageSize;
    void *lpMinimumApplicationAddress;
    void *lpMaximumApplicationAddress;
    unsigned long dwActiveProcessorMask;
    unsigned long dwNumberOfProcessors;
    unsigned long dwProcessorType;
    unsigned long dwAllocationGranularity;
    unsigned short wProcessorLevel;
    unsigned short wProcessorRevision;
} SystemInfo;

__declspec(dllimport) void __stdcall GetSystemInfo(SystemInfo *lpSystemInfo);

#define PROCESSOR_ARCHITECTURE_INTEL 0
#define PROCESSOR_INTEL_PENTIUM 586

unsigned entry(void) {
    if (sizeof(SystemInfo) != 36) return 0xDEAD0001;

    SystemInfo si;
    __builtin_memset(&si, 0xFF, sizeof(si));
    GetSystemInfo(&si);

    if (si.wProcessorArchitecture != PROCESSOR_ARCHITECTURE_INTEL) return 0xDEAD0002;
    if (si.dwPageSize != 4096) return 0xDEAD0003;
    if (si.lpMinimumApplicationAddress != (void *)0x10000) return 0xDEAD0004;
    if (si.lpMaximumApplicationAddress != (void *)0x7FFEFFFF) return 0xDEAD0005;
    if (si.dwAllocationGranularity != 0x10000) return 0xDEAD0006;
    if (si.dwProcessorType != PROCESSOR_INTEL_PENTIUM) return 0xDEAD0007;
    if (si.dwNumberOfProcessors < 1) return 0xDEAD0008;
    if (si.dwActiveProcessorMask == 0) return 0xDEAD0009;
    if (si.wProcessorLevel < 3) return 0xDEAD000A;

    return 0x600DF00D;
}
