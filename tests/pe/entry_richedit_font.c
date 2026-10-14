/* RichEdit font faces: EM_SETCHARFORMAT szFaceName drives an RTF font
 * table, and EM_GETCHARFORMAT reports the uniform face back. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <richedit.h>
#include <stddef.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
_Static_assert(offsetof(CHARFORMATW, szFaceName) == 26, "CHARFORMATW face offset");

static BYTE output[512];
static size_t output_len;

static DWORD CALLBACK write_stream(DWORD_PTR cookie, LPBYTE buffer, LONG count, LONG *done) {
    (void)cookie;
    size_t room = sizeof(output) - output_len;
    size_t n = room < (size_t)count ? room : (size_t)count;
    for (size_t i = 0; i < n; ++i) output[output_len++] = buffer[i];
    *done = (LONG)n;
    return n == (size_t)count ? 0 : ERROR_WRITE_FAULT;
}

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

    SendMessageW(edit, EM_SETSEL, 0, 0);
    SendMessageW(edit, EM_REPLACESEL, FALSE, (LPARAM)L"Hi");

    /* Whole control to Courier New. */
    CHARFORMATW cf = {0};
    cf.cbSize = sizeof(cf);
    cf.dwMask = CFM_FACE;
    lstrcpyW(cf.szFaceName, L"Courier New");
    SendMessageW(edit, EM_SETSEL, 0, 2);
    SendMessageW(edit, EM_SETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);

    /* GETCHARFORMAT reports the uniform face. */
    CHARFORMATW got = {0};
    got.cbSize = sizeof(got);
    SendMessageW(edit, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&got);
    CHECK(got.dwMask & CFM_FACE);
    CHECK(lstrcmpW(got.szFaceName, L"Courier New") == 0);

    /* The RTF has a font table naming the face and references it. */
    EDITSTREAM es = {0};
    es.pfnCallback = write_stream;
    if (SendMessageW(edit, EM_STREAMOUT, SF_RTF, (LPARAM)&es) == 0 || es.dwError != 0) return 102;
    CHECK(contains("\\fonttbl") && contains("Courier New"));
    CHECK(contains("\\f0"));

    CHECK(DestroyWindow(edit));
    return 42;
}
