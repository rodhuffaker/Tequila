/* PE32 (32-bit) fixture for tequila-loader32's OLEAUT32.dll bindings:
 * SysAllocStringLen/SysFreeString/SysReAllocStringLen (real BSTR
 * management) and VariantInit/VariantClear/VariantCopy (the VARIANT
 * trio that needs no real COM object model). Checks: a real BSTR's
 * own 4-byte length prefix (confirmed against Wine's own
 * dlls/oleaut32/oleaut.c); a NULL-source allocation is zero-filled;
 * SysReAllocStringLen both replaces content (a real new source given)
 * and preserves old content (no new source given); VariantInit's real
 * 16-byte zero-fill; VariantClear frees a BSTR and resets vt to
 * VT_EMPTY; VariantCopy deep-copies a BSTR into a distinct allocation,
 * shallow-copies a plain numeric VARTYPE, and is a real, documented
 * no-op when source and destination are the same VARIANT. Returns one
 * of several distinct 0xDEAD000N sentinels naming exactly which step
 * failed, or 0x600DF00D if every step succeeded. */

typedef unsigned short wchar_t_;
typedef wchar_t_ *BSTR;

typedef struct {
    unsigned short vt;
    unsigned short reserved1;
    unsigned short reserved2;
    unsigned short reserved3;
    union {
        long lVal;
        BSTR bstrVal;
        unsigned char bytes[8];
    } val;
} Variant;

#define VT_EMPTY 0
#define VT_I4 3
#define VT_BSTR 8

__declspec(dllimport) BSTR __stdcall SysAllocStringLen(const wchar_t_ *, unsigned);
__declspec(dllimport) void __stdcall SysFreeString(BSTR);
__declspec(dllimport) int __stdcall SysReAllocStringLen(BSTR *, const wchar_t_ *, unsigned);
__declspec(dllimport) void __stdcall VariantInit(Variant *);
__declspec(dllimport) unsigned __stdcall VariantClear(Variant *);
__declspec(dllimport) unsigned __stdcall VariantCopy(Variant *, const Variant *);

static unsigned bstr_prefix(BSTR b) {
    return *(unsigned *)((char *)b - 4);
}

static int wide_eq(const wchar_t_ *got, const wchar_t_ *want, int n) {
    for (int i = 0; i < n; i++) {
        if (got[i] != want[i]) {
            return 0;
        }
    }
    return 1;
}

unsigned entry(void) {
    static const wchar_t_ hi[] = {'H', 'i', 0};

    BSTR a = SysAllocStringLen(hi, 2);
    if (!a) {
        return 0xDEAD0001;
    }
    if (bstr_prefix(a) != 4 || !wide_eq(a, hi, 2) || a[2] != 0) {
        return 0xDEAD0002;
    }

    BSTR zeroed = SysAllocStringLen(0, 3);
    if (!zeroed || bstr_prefix(zeroed) != 6 || zeroed[0] || zeroed[1] || zeroed[2] || zeroed[3]) {
        return 0xDEAD0003;
    }
    SysFreeString(zeroed);

    static const wchar_t_ longer[] = {'H', 'e', 'l', 'l', 'o', 0};
    BSTR grown = SysAllocStringLen(hi, 2); /* a separate BSTR: `a` is kept alive and freed only once, below. */
    if (!SysReAllocStringLen(&grown, longer, 5)) {
        return 0xDEAD0004;
    }
    if (bstr_prefix(grown) != 10 || !wide_eq(grown, longer, 5) || grown[5] != 0) {
        return 0xDEAD0005;
    }

    BSTR shrunk = grown;
    if (!SysReAllocStringLen(&shrunk, 0, 2)) {
        return 0xDEAD0006;
    }
    /* No new source given: real SysReAllocStringLen preserves up to
     * the new length of the old content - "He" from "Hello". */
    static const wchar_t_ expect_he[] = {'H', 'e'};
    if (bstr_prefix(shrunk) != 4 || !wide_eq(shrunk, expect_he, 2) || shrunk[2] != 0) {
        return 0xDEAD0007;
    }
    SysFreeString(shrunk);

    Variant v;
    VariantInit(&v);
    const unsigned char *raw = (const unsigned char *)&v;
    for (int i = 0; i < 16; i++) {
        if (raw[i] != 0) {
            return 0xDEAD0008;
        }
    }

    v.vt = VT_BSTR;
    v.val.bstrVal = SysAllocStringLen(hi, 2);
    if (VariantClear(&v) != 0 || v.vt != VT_EMPTY) {
        return 0xDEAD0009;
    }

    Variant src;
    VariantInit(&src);
    src.vt = VT_BSTR;
    src.val.bstrVal = SysAllocStringLen(hi, 2);

    Variant dest;
    VariantInit(&dest);
    if (VariantCopy(&dest, &src) != 0) {
        return 0xDEAD000A;
    }
    if (dest.vt != VT_BSTR || dest.val.bstrVal == src.val.bstrVal) {
        return 0xDEAD000B; /* must be a real, distinct allocation. */
    }
    if (!wide_eq(dest.val.bstrVal, hi, 2)) {
        return 0xDEAD000C;
    }

    Variant num;
    VariantInit(&num);
    num.vt = VT_I4;
    num.val.lVal = 0x1234;
    Variant num_dest;
    VariantInit(&num_dest);
    if (VariantCopy(&num_dest, &num) != 0 || num_dest.vt != VT_I4 || num_dest.val.lVal != 0x1234) {
        return 0xDEAD000D;
    }

    /* A real, documented no-op: source and destination the same
     * VARIANT must not touch it at all. */
    BSTR before = src.val.bstrVal;
    if (VariantCopy(&src, &src) != 0 || src.vt != VT_BSTR || src.val.bstrVal != before) {
        return 0xDEAD000E;
    }

    VariantClear(&src);
    VariantClear(&dest);
    SysFreeString(a);

    return 0x600DF00D;
}
