/* PE32 (32-bit) fixture for tequila-loader32's VariantChangeType
 * (OLEAUT32.dll) binding.
 *
 * Checks real conversions among the four VARTYPEs this binding
 * supports (VT_I4, VT_R8, VT_BOOL, VT_BSTR) plus a VT_EMPTY source:
 * I4->R8, R8->I4 (truncating), I4->BSTR ("42"), BSTR->I4 (parsing
 * "42"), BOOL->BSTR ("True"/"False", not "-1"/"0"), BSTR->BOOL
 * (parsing "True"/"False" case-insensitively, and a plain numeric
 * string), VT_EMPTY->I4 (0) and VT_EMPTY->BSTR (an empty string), a
 * same-type "conversion" behaving as a real copy, and an unsupported
 * target VARTYPE failing with DISP_E_TYPEMISMATCH. Returns
 * 0xDEAD000N naming exactly which step failed, or 0x600DF00D on full
 * success. */

typedef unsigned short wchar_t_;
typedef wchar_t_ *BSTR;

typedef struct {
    unsigned short vt;
    unsigned short reserved1;
    unsigned short reserved2;
    unsigned short reserved3;
    union {
        long lVal;
        double dblVal;
        short boolVal;
        BSTR bstrVal;
        unsigned char bytes[8];
    } val;
} Variant;

#define VT_EMPTY 0
#define VT_I4 3
#define VT_R8 5
#define VT_BSTR 8
#define VT_BOOL 11
#define DISP_E_TYPEMISMATCH 0x80020005UL

__declspec(dllimport) long __stdcall VariantChangeType(Variant *, Variant *, unsigned short, unsigned short);
__declspec(dllimport) BSTR __stdcall SysAllocStringLen(const wchar_t_ *, unsigned);
__declspec(dllimport) void __stdcall VariantInit(Variant *);
__declspec(dllimport) long __stdcall VariantClear(Variant *);

static void widen(const char *narrow, wchar_t_ *wide) {
    do {
        *wide++ = (wchar_t_)(unsigned char)*narrow;
    } while (*narrow++);
}

static int bstr_eq(BSTR b, const char *narrow) {
    if (!b) {
        return narrow[0] == 0;
    }
    while (*narrow) {
        if (*b != (wchar_t_)(unsigned char)*narrow) {
            return 0;
        }
        b++;
        narrow++;
    }
    return *b == 0;
}

static unsigned narrow_len(const char *text) {
    unsigned n = 0;
    while (text[n]) {
        n++;
    }
    return n;
}

static Variant make_bstr(const char *text) {
    wchar_t_ wide[32];
    widen(text, wide);
    Variant v;
    VariantInit(&v);
    v.vt = VT_BSTR;
    v.val.bstrVal = SysAllocStringLen(wide, narrow_len(text));
    return v;
}

unsigned entry(void) {
    Variant src, dest;

    /* I4 -> R8. */
    VariantInit(&src);
    src.vt = VT_I4;
    src.val.lVal = 7;
    VariantInit(&dest);
    if (VariantChangeType(&dest, &src, 0, VT_R8) != 0 || dest.vt != VT_R8 || dest.val.dblVal != 7.0) {
        return 0xDEAD0001;
    }

    /* R8 -> I4 (truncating toward zero). */
    VariantInit(&src);
    src.vt = VT_R8;
    src.val.dblVal = 3.75;
    VariantInit(&dest);
    if (VariantChangeType(&dest, &src, 0, VT_I4) != 0 || dest.vt != VT_I4 || dest.val.lVal != 3) {
        return 0xDEAD0002;
    }

    /* I4 -> BSTR. */
    VariantInit(&src);
    src.vt = VT_I4;
    src.val.lVal = 42;
    VariantInit(&dest);
    if (VariantChangeType(&dest, &src, 0, VT_BSTR) != 0 || dest.vt != VT_BSTR ||
        !bstr_eq(dest.val.bstrVal, "42")) {
        return 0xDEAD0003;
    }
    VariantClear(&dest);

    /* BSTR "42" -> I4. */
    src = make_bstr("42");
    VariantInit(&dest);
    if (VariantChangeType(&dest, &src, 0, VT_I4) != 0 || dest.vt != VT_I4 || dest.val.lVal != 42) {
        return 0xDEAD0004;
    }
    VariantClear(&src);

    /* BOOL(true) -> BSTR: the real English word, not "-1". */
    VariantInit(&src);
    src.vt = VT_BOOL;
    src.val.boolVal = -1;
    VariantInit(&dest);
    if (VariantChangeType(&dest, &src, 0, VT_BSTR) != 0 || !bstr_eq(dest.val.bstrVal, "True")) {
        return 0xDEAD0005;
    }
    VariantClear(&dest);

    /* BOOL(false) -> BSTR. */
    VariantInit(&src);
    src.vt = VT_BOOL;
    src.val.boolVal = 0;
    VariantInit(&dest);
    if (VariantChangeType(&dest, &src, 0, VT_BSTR) != 0 || !bstr_eq(dest.val.bstrVal, "False")) {
        return 0xDEAD0006;
    }
    VariantClear(&dest);

    /* BSTR "True"/"False" (case-insensitive) -> BOOL. */
    src = make_bstr("tRuE");
    VariantInit(&dest);
    if (VariantChangeType(&dest, &src, 0, VT_BOOL) != 0 || dest.val.boolVal != -1) {
        return 0xDEAD0007;
    }
    VariantClear(&src);
    src = make_bstr("false");
    VariantInit(&dest);
    if (VariantChangeType(&dest, &src, 0, VT_BOOL) != 0 || dest.val.boolVal != 0) {
        return 0xDEAD0008;
    }
    VariantClear(&src);

    /* A plain numeric BSTR also converts to BOOL (nonzero -> true). */
    src = make_bstr("5");
    VariantInit(&dest);
    if (VariantChangeType(&dest, &src, 0, VT_BOOL) != 0 || dest.val.boolVal != -1) {
        return 0xDEAD0009;
    }
    VariantClear(&src);

    /* VT_EMPTY -> I4 is 0. */
    VariantInit(&src);
    VariantInit(&dest);
    if (VariantChangeType(&dest, &src, 0, VT_I4) != 0 || dest.val.lVal != 0) {
        return 0xDEAD000A;
    }

    /* VT_EMPTY -> BSTR is an empty string. */
    VariantInit(&src);
    VariantInit(&dest);
    if (VariantChangeType(&dest, &src, 0, VT_BSTR) != 0 || !bstr_eq(dest.val.bstrVal, "")) {
        return 0xDEAD000B;
    }
    VariantClear(&dest);

    /* Same source/target VARTYPE behaves as a real copy. */
    VariantInit(&src);
    src.vt = VT_I4;
    src.val.lVal = 99;
    VariantInit(&dest);
    if (VariantChangeType(&dest, &src, 0, VT_I4) != 0 || dest.val.lVal != 99) {
        return 0xDEAD000C;
    }

    /* An unsupported target VARTYPE fails, not guesses. */
    VariantInit(&src);
    src.vt = VT_I4;
    src.val.lVal = 1;
    VariantInit(&dest);
    if ((unsigned long)VariantChangeType(&dest, &src, 0, 9 /* VT_DISPATCH */) != DISP_E_TYPEMISMATCH) {
        return 0xDEAD000D;
    }

    return 0x600DF00D;
}
