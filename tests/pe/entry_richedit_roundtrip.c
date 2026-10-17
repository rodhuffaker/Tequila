/* An unedited RTF document streams back out byte-faithfully (formatting
 * preserved); after an edit supported formatting survives serialization. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <richedit.h>
#include <stddef.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)

static const BYTE source[] =
    "{\\rtf1\\ansi\\deff0{\\fonttbl{\\f0\\fnil Arial;}}\\b Hello\\b0\\par world}";
static BYTE output[512];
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
    if (SendMessageW(edit, EM_STREAMIN, SF_RTF, (LPARAM)&es) != 11 || es.dwError != 0) return 102;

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

    /* Unedited: the full source document comes back verbatim. */
    es.dwError = 0;
    es.pfnCallback = write_stream;
    if (SendMessageW(edit, EM_STREAMOUT, SF_RTF, (LPARAM)&es) == 0 || es.dwError != 0) return 103;
    if (output_len != sizeof(source) - 1) return 104;
    for (size_t i = 0; i < output_len; ++i)
        if (output[i] != source[i]) return 105;
    CHECK(contains("\\b ") && contains("fonttbl"));

    /* Edit the text: the retained document is dropped. */
    SendMessageW(edit, EM_SETSEL, -1, -1);
    SendMessageW(edit, EM_REPLACESEL, FALSE, (LPARAM)L"!");

    output_len = 0;
    es.dwError = 0;
    if (SendMessageW(edit, EM_STREAMOUT, SF_RTF, (LPARAM)&es) == 0 || es.dwError != 0) return 106;
    if (output[0] != '{' || output[1] != '\\') return 107;
    if (!contains("fonttbl") || !contains("\\b ")) return 108;
    CHECK(contains("world!"));

    CHECK(DestroyWindow(edit));
    return 42;
}
