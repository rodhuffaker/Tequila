/* PE32 (32-bit) fixture for tequila-loader32's GetModuleHandleA/
 * GetModuleHandleW/GetProcAddress - but only ever against this
 * loader's own single running module, the only one there is no
 * LoadLibrary yet to ever produce a second of. Exports two real
 * functions of its own (below), found and actually *called* through
 * the real guest pointer GetProcAddress hands back - not just checked
 * for non-NULL - by name (one via GetModuleHandleA(NULL)'s own
 * handle, one via GetProcAddress(NULL, ...)'s real "defaults to this
 * module" rule) and by ordinal, plus three lookups that must come back
 * NULL: an unknown function name, a non-existent module name, and a
 * bogus HMODULE that is neither NULL nor this module's own. */

#define MAKEINTRESOURCEA(id) ((const char *)(unsigned long)(unsigned short)(id))

__declspec(dllimport) void *__stdcall GetModuleHandleA(const char *);
__declspec(dllimport) void *__stdcall GetProcAddress(void *, const char *);

__declspec(dllexport) unsigned __stdcall ExportedFunction(void) {
    return 0x1234ABCD;
}

__declspec(dllexport) unsigned __stdcall AnotherExport(unsigned x) {
    return x + 1;
}

typedef unsigned(__stdcall *exported_fn_t)(void);
typedef unsigned(__stdcall *another_export_fn_t)(unsigned);

unsigned entry(void) {
    void *self = GetModuleHandleA(0);
    if (!self) {
        return 0xDEAD0001;
    }

    void *fn1 = GetProcAddress(self, "ExportedFunction@0");
    if (!fn1) {
        return 0xDEAD0002;
    }
    if (((exported_fn_t)fn1)() != 0x1234ABCD) {
        return 0xDEAD0003;
    }

    /* hModule == NULL must default to this same module, real
     * GetProcAddress's own rule (dlls/kernel32/module.c), not a
     * shortcut taken here. */
    void *fn2 = GetProcAddress(0, "AnotherExport@4");
    if (!fn2) {
        return 0xDEAD0004;
    }
    if (((another_export_fn_t)fn2)(41) != 42) {
        return 0xDEAD0005;
    }

    /* Ordinal 2 is ExportedFunction's own real ordinal - the linker
     * assigns these alphabetically by decorated name, not declaration
     * order (AnotherExport@4 got 1, ExportedFunction@0 got 2),
     * confirmed against the real linked .exe before writing this, not
     * guessed. */
    void *by_ordinal = GetProcAddress(self, MAKEINTRESOURCEA(2));
    if (!by_ordinal) {
        return 0xDEAD0006;
    }
    if (((exported_fn_t)by_ordinal)() != 0x1234ABCD) {
        return 0xDEAD0007;
    }

    if (GetProcAddress(self, "NoSuchFunction@0")) {
        return 0xDEAD0008;
    }
    if (GetModuleHandleA("somename.dll")) {
        return 0xDEAD0009;
    }
    if (GetProcAddress((void *)0x12345678, "ExportedFunction@0")) {
        return 0xDEAD000A;
    }

    return 0x600DF00D;
}
