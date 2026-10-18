/* An unedited RTF document streams back out byte-faithfully (formatting
 * preserved); after an edit supported formatting survives serialization. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <richedit.h>
#include <stddef.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)

static const BYTE source[] =
    "{\\rtf1\\ansi\\ansicpg1252\\deff0{\\fonttbl{\\f0\\fnil Arial;}}"
    "\\qc\\li720\\ri120\\fi-120\\tx900\\b Hello\\b0\\par\\pard\\qr "
    "world \\'93\\u945?\\'94 \x80}";
static BYTE output[1024];
static size_t input_at, output_len;

static DWORD CALLBACK read_stream(DWORD_PTR cookie, LPBYTE buffer, LONG count, LONG *done) {
    (void)cookie;
    size_t left = sizeof(source) - 1 - input_at;
    size_t n = left < (size_t)count ? left : (size_t)count;
    for (size_t i = 0; i < n; ++i) buffer[i] = source[input_at++];
    *done = (LONG)n;
    return 0;
}

static DWORD CALLBACK write_stream(DWORD_PTR cookie, LPBYTE buffer, LONG count, LONG *done) {
    (void)cookie;
    size_t room = sizeof(output) - output_len;
    size_t n = room < (size_t)count ? room : (size_t)count;
    for (size_t i = 0; i < n; ++i) output[output_len++] = buffer[i];
    *done = (LONG)n;
    return n == (size_t)count ? 0 : ERROR_WRITE_FAULT;
}

static DWORD CALLBACK read_saved(DWORD_PTR cookie, LPBYTE buffer, LONG count, LONG *done) {
    (void)cookie;
    size_t left = output_len - input_at;
    size_t n = left < (size_t)count ? left : (size_t)count;
    for (size_t i = 0; i < n; ++i) buffer[i] = output[input_at++];
    *done = (LONG)n;
    return 0;
}

/* Whether output[0..output_len) contains needle. */
static int contains(const char *needle) {
    size_t nlen = 0;
    while (needle[nlen]) nlen++;
    if (nlen > output_len) return 0;
    for (size_t i = 0; i + nlen <= output_len; ++i) {
        size_t j = 0;
        while (j < nlen && output[i + j] == (BYTE)needle[j]) j++;
        if (j == nlen) return 1;
    }
    return 0;
}

int entry(void) {
    HWND edit = CreateWindowExW(0, L"RichEdit20W", L"", WS_POPUP,
                                0, 0, 100, 100, NULL, NULL, GetModuleHandleW(NULL), NULL);
    if (!edit) return 101;

    EDITSTREAM es = {0};
    es.pfnCallback = read_stream;
    if (SendMessageW(edit, EM_STREAMIN, SF_RTF, (LPARAM)&es) != 17 || es.dwError != 0) return 102;

    /* Imported runs are observable before an edit. */
    CHARFORMATW cf = {0};
    cf.cbSize = sizeof(cf);
    SendMessageW(edit, EM_SETSEL, 0, 5);
    SendMessageW(edit, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);
    CHECK((cf.dwMask & CFM_BOLD) && (cf.dwEffects & CFE_BOLD));
    CHECK((cf.dwMask & CFM_FACE) && cf.szFaceName[0] == L'A');
    SendMessageW(edit, EM_SETSEL, 6, 11);
    SendMessageW(edit, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);
    CHECK((cf.dwMask & CFM_BOLD) && !(cf.dwEffects & CFE_BOLD));

    WCHAR text[64] = {0};
    CHECK(SendMessageW(edit, WM_GETTEXT, 64, (LPARAM)text) == 17);
    CHECK(text[12] == 0x201c && text[13] == 0x03b1 && text[14] == 0x201d);
    CHECK(text[16] == 0x20ac);
    PARAFORMAT pf = {0}; pf.cbSize = sizeof(pf);
    SendMessageW(edit, EM_SETSEL, 0, 0);
    SendMessageW(edit, EM_GETPARAFORMAT, 0, (LPARAM)&pf);
    CHECK(pf.wAlignment == PFA_CENTER && pf.dxStartIndent == 600);
    CHECK(pf.dxRightIndent == 120 && pf.dxOffset == 120);
    CHECK(pf.cTabCount == 1 && pf.rgxTabs[0] == 900);
    SendMessageW(edit, EM_SETSEL, 6, 6);
    SendMessageW(edit, EM_GETPARAFORMAT, 0, (LPARAM)&pf);
    CHECK(pf.wAlignment == PFA_RIGHT && pf.dxStartIndent == 0 && pf.cTabCount == 0);

    /* Toolbar refreshes can reapply unchanged formats after a save. */
    SendMessageW(edit, EM_SETMODIFY, FALSE, 0);
    SendMessageW(edit, EM_SETSEL, 0, 5);
    cf.dwMask = CFM_BOLD; cf.dwEffects = CFE_BOLD;
    CHECK(SendMessageW(edit, EM_SETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf));
    CHECK(!SendMessageW(edit, EM_GETMODIFY, 0, 0));
    SendMessageW(edit, EM_GETPARAFORMAT, 0, (LPARAM)&pf);
    CHECK(SendMessageW(edit, EM_SETPARAFORMAT, 0, (LPARAM)&pf));
    CHECK(!SendMessageW(edit, EM_GETMODIFY, 0, 0));

    /* Default format updates do not reformat or dirty existing runs. */
    cf.dwMask = CFM_ITALIC; cf.dwEffects = CFE_ITALIC;
    CHECK(SendMessageW(edit, EM_SETCHARFORMAT, 0, (LPARAM)&cf));
    CHECK(!SendMessageW(edit, EM_GETMODIFY, 0, 0));
    SendMessageW(edit, EM_GETCHARFORMAT, 0, (LPARAM)&cf);
    CHECK(cf.dwEffects & CFE_ITALIC);
    SendMessageW(edit, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);
    CHECK((cf.dwEffects & CFE_BOLD) && !(cf.dwEffects & CFE_ITALIC));

    /* Unedited: the full source document comes back verbatim. */
    es.dwError = 0;
    es.pfnCallback = write_stream;
    if (SendMessageW(edit, EM_STREAMOUT, SF_RTF, (LPARAM)&es) == 0 || es.dwError != 0) return 103;
    if (output_len != sizeof(source) - 1) return 104;
    for (size_t i = 0; i < output_len; ++i)
        if (output[i] != source[i]) return 105;
    CHECK(contains("\\b ") && contains("fonttbl"));

    /* Edit the text: the retained document is dropped. */
    SendMessageW(edit, EM_SETSEL, 17, 17);
    SendMessageW(edit, EM_REPLACESEL, FALSE, (LPARAM)L"!");

    CHECK(SendMessageW(edit, EM_GETMODIFY, 0, 0));
    output_len = 0;
    es.dwError = 0;
    if (SendMessageW(edit, EM_STREAMOUT, SF_RTF, (LPARAM)&es) == 0 || es.dwError != 0) return 106;
    if (output[0] != '{' || output[1] != '\\') return 107;
    if (!contains("fonttbl") || !contains("\\b ")) return 108;
    CHECK(contains("world "));
    CHECK(contains("\\u8220?") && contains("\\u945?") && contains("\\u8364?"));
    CHECK(contains("\\pard\\qc\\li720\\ri120\\fi-120\\tx900"));
    CHECK(contains("\\pard\\qr\\li0\\ri0\\fi0"));
    /* Reopen the bytes produced after the edit, rather than the source. */
    CHECK(DestroyWindow(edit));
    edit = CreateWindowExW(0, L"RichEdit20W", L"", WS_POPUP,
                          0, 0, 100, 100, NULL, NULL, GetModuleHandleW(NULL), NULL);
    CHECK(edit);
    input_at = 0;
    es.pfnCallback = read_saved;
    CHECK(SendMessageW(edit, EM_STREAMIN, SF_RTF, (LPARAM)&es) == 18 && !es.dwError);
    CHECK(SendMessageW(edit, WM_GETTEXT, 64, (LPARAM)text) == 18);
    CHECK(text[12] == 0x201c && text[13] == 0x03b1 && text[16] == 0x20ac && text[17] == L'!');
    SendMessageW(edit, EM_SETSEL, 0, 5);
    SendMessageW(edit, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);
    CHECK(cf.dwEffects & CFE_BOLD);
    SendMessageW(edit, EM_GETPARAFORMAT, 0, (LPARAM)&pf);
    CHECK(pf.wAlignment == PFA_CENTER && pf.dxStartIndent == 600 && pf.rgxTabs[0] == 900);

    CHECK(DestroyWindow(edit));
    return 42;
}
