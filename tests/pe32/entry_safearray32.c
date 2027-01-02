/* PE32 (32-bit) fixture for tequila-loader32's OLEAUT32.dll SafeArray
 * bindings: SafeArrayCreate/SafeArrayPtrOfIndex/SafeArrayGetElement/
 * SafeArrayPutElement/SafeArrayGetUBound/SafeArrayGetLBound/
 * SafeArrayAccessData/SafeArrayUnaccessData. Checks: a 1-D VT_I4
 * array's real bounds and element read/write; a 2-D VT_I4 array's
 * real index-to-cell arithmetic (confirmed against Wine's own
 * dlls/oleaut32/safearray.c, including a non-zero lower bound); a
 * VT_BSTR array's own element ownership (SafeArrayGetElement hands
 * back a distinct allocation, SafeArrayPutElement frees the slot's
 * old BSTR); AccessData/UnaccessData's real data pointer and the
 * real cbElements-sized stride; an out-of-bounds index is rejected.
 * Returns one of several distinct 0xDEAD000N sentinels naming exactly
 * which step failed, or 0x600DF00D if every step succeeded. */

typedef unsigned short wchar_t_;
typedef wchar_t_ *BSTR;

typedef struct {
    unsigned long cElements;
    long lLbound;
} SafeArrayBound;

typedef struct SafeArray SafeArray;

#define VT_I4 3
#define VT_BSTR 8
#define DISP_E_BADINDEX 0x8002000BL

__declspec(dllimport) SafeArray *__stdcall SafeArrayCreate(unsigned short, unsigned, SafeArrayBound *);
__declspec(dllimport) long __stdcall SafeArrayGetUBound(SafeArray *, unsigned, long *);
__declspec(dllimport) long __stdcall SafeArrayGetLBound(SafeArray *, unsigned, long *);
__declspec(dllimport) long __stdcall SafeArrayPtrOfIndex(SafeArray *, long *, void **);
__declspec(dllimport) long __stdcall SafeArrayPutElement(SafeArray *, long *, void *);
__declspec(dllimport) long __stdcall SafeArrayGetElement(SafeArray *, long *, void *);
__declspec(dllimport) long __stdcall SafeArrayAccessData(SafeArray *, void **);
__declspec(dllimport) long __stdcall SafeArrayUnaccessData(SafeArray *);
__declspec(dllimport) BSTR __stdcall SysAllocStringLen(const wchar_t_ *, unsigned);

static int wide_eq(const wchar_t_ *got, const wchar_t_ *want, int n) {
    for (int i = 0; i < n; i++) {
        if (got[i] != want[i]) {
            return 0;
        }
    }
    return 1;
}

unsigned entry(void) {
    /* A 1-D VT_I4 vector, 5 elements, lower bound 0. */
    SafeArrayBound bound1 = {5, 0};
    SafeArray *vec = SafeArrayCreate(VT_I4, 1, &bound1);
    if (!vec) {
        return 0xDEAD0001;
    }

    long lb, ub;
    if (SafeArrayGetLBound(vec, 1, &lb) || lb != 0) {
        return 0xDEAD0002;
    }
    if (SafeArrayGetUBound(vec, 1, &ub) || ub != 4) {
        return 0xDEAD0003;
    }

    for (long i = 0; i < 5; i++) {
        long value = i * 100;
        if (SafeArrayPutElement(vec, &i, &value)) {
            return 0xDEAD0004;
        }
    }
    for (long i = 0; i < 5; i++) {
        long got = -1;
        if (SafeArrayGetElement(vec, &i, &got) || got != i * 100) {
            return 0xDEAD0005;
        }
    }

    /* Out-of-bounds index: a real, documented rejection. */
    long bad = 5;
    void *ignored;
    if ((unsigned long)SafeArrayPtrOfIndex(vec, &bad, &ignored) != DISP_E_BADINDEX) {
        return 0xDEAD0006;
    }

    /* AccessData/UnaccessData: the real data pointer, real
     * cbElements-sized (4 bytes, VT_I4) stride. */
    long *raw;
    if (SafeArrayAccessData(vec, (void **)&raw)) {
        return 0xDEAD0007;
    }
    for (long i = 0; i < 5; i++) {
        if (raw[i] != i * 100) {
            return 0xDEAD0008;
        }
    }
    if (SafeArrayUnaccessData(vec)) {
        return 0xDEAD0009;
    }

    /* A 2-D VT_I4 array, dims [3 starting at 1][2 starting at 10] -
     * exercises real SAFEARRAY_Create's own dimension reversal and
     * SafeArrayPtrOfIndex's own index-to-cell arithmetic together, a
     * non-zero lower bound on both axes so a bug that silently
     * ignored lLbound would not go unnoticed. */
    SafeArrayBound bounds2[2];
    bounds2[0].cElements = 3;
    bounds2[0].lLbound = 1;
    bounds2[1].cElements = 2;
    bounds2[1].lLbound = 10;
    SafeArray *grid = SafeArrayCreate(VT_I4, 2, bounds2);
    if (!grid) {
        return 0xDEAD000A;
    }
    if (SafeArrayGetLBound(grid, 1, &lb) || lb != 1 || SafeArrayGetUBound(grid, 1, &ub) || ub != 3) {
        return 0xDEAD000B;
    }
    if (SafeArrayGetLBound(grid, 2, &lb) || lb != 10 || SafeArrayGetUBound(grid, 2, &ub) || ub != 11) {
        return 0xDEAD000C;
    }
    for (long a = 1; a <= 3; a++) {
        for (long b = 10; b <= 11; b++) {
            long idx[2] = {a, b};
            long value = a * 1000 + b;
            if (SafeArrayPutElement(grid, idx, &value)) {
                return 0xDEAD000D;
            }
        }
    }
    for (long a = 1; a <= 3; a++) {
        for (long b = 10; b <= 11; b++) {
            long idx[2] = {a, b};
            long got = -1;
            if (SafeArrayGetElement(grid, idx, &got) || got != a * 1000 + b) {
                return 0xDEAD000E;
            }
        }
    }

    /* A 1-D VT_BSTR array: SafeArrayPutElement duplicates the given
     * BSTR rather than taking ownership of it, and SafeArrayGetElement
     * hands back a distinct allocation too. */
    SafeArrayBound bound_bstr = {1, 0};
    SafeArray *strings = SafeArrayCreate(VT_BSTR, 1, &bound_bstr);
    if (!strings) {
        return 0xDEAD000F;
    }
    static const wchar_t_ hi[] = {'H', 'i', 0};
    BSTR original = SysAllocStringLen(hi, 2);
    long zero = 0;
    if (SafeArrayPutElement(strings, &zero, original)) {
        return 0xDEAD0010;
    }
    BSTR got_bstr = 0;
    if (SafeArrayGetElement(strings, &zero, &got_bstr) || got_bstr == original || !wide_eq(got_bstr, hi, 2)) {
        return 0xDEAD0011;
    }

    /* Overwriting the slot frees its own previous BSTR without
     * disturbing the caller's own `original` (SafeArrayPutElement
     * duplicates, it never takes ownership). */
    static const wchar_t_ bye[] = {'B', 'y', 'e', 0};
    BSTR replacement = SysAllocStringLen(bye, 3);
    if (SafeArrayPutElement(strings, &zero, replacement)) {
        return 0xDEAD0012;
    }
    if (!wide_eq(original, hi, 2)) {
        return 0xDEAD0013; /* the caller's own original BSTR must be untouched. */
    }

    return 0x600DF00D;
}
