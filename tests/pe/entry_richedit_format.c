/* Per-character formatting: EM_SETCHARFORMAT over selections drives the
 * RTF output and EM_GETCHARFORMAT reports the uniform attributes. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <richedit.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)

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

static void set_format(HWND e, DWORD mask, DWORD effects, LONG height, COLORREF color) {
    CHARFORMATW cf = {0};
    cf.cbSize = sizeof(cf);
    cf.dwMask = mask;
    cf.dwEffects = effects;
    cf.yHeight = height;
    cf.crTextColor = color;
    SendMessageW(e, EM_SETCHARFORMAT, SCF_SELECTION, (LPARAM)&cf);
}

int entry(void) {
    HWND edit = CreateWindowExW(0, L"RichEdit20W", L"", WS_POPUP,
                                0, 0, 100, 100, NULL, NULL, GetModuleHandleW(NULL), NULL);
    if (!edit) return 101;

    /* Type "Hello world" (11 characters). */
    SendMessageW(edit, EM_SETSEL, 0, 0);
    SendMessageW(edit, EM_REPLACESEL, FALSE, (LPARAM)L"Hello world");

    /* "Hello" bold + red; "world" italic. */
    SendMessageW(edit, EM_SETSEL, 0, 5);
    set_format(edit, CFM_BOLD | CFM_COLOR, CFE_BOLD, 0, RGB(255, 0, 0));
    SendMessageW(edit, EM_SETSEL, 6, 11);
    set_format(edit, CFM_ITALIC, CFE_ITALIC, 0, 0);

    /* The italic run reports italic, not bold. */
    CHARFORMATW got = {0};
    got.cbSize = sizeof(got);
    SendMessageW(edit, EM_SETSEL, 6, 11);
    SendMessageW(edit, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&got);
    CHECK((got.dwEffects & CFE_ITALIC) && !(got.dwEffects & CFE_BOLD));
    CHECK((got.dwMask & CFM_ITALIC) && (got.dwMask & CFM_BOLD));

    /* A span covering both runs has no uniform bold/italic. */
    got.dwMask = 0;
    SendMessageW(edit, EM_SETSEL, 0, 11);
    SendMessageW(edit, EM_GETCHARFORMAT, SCF_SELECTION, (LPARAM)&got);
    CHECK(!(got.dwMask & CFM_BOLD) && !(got.dwMask & CFM_ITALIC));

    /* The RTF carries the runs and a color table. */
    EDITSTREAM es = {0};
    es.pfnCallback = write_stream;
    if (SendMessageW(edit, EM_STREAMOUT, SF_RTF, (LPARAM)&es) == 0 || es.dwError != 0) return 102;
    CHECK(contains("\\b\\cf1") && contains("\\i "));
    CHECK(contains("\\colortbl") && contains("\\red255\\green0\\blue0"));
    CHECK(contains("Hello") && contains("world"));

    CHECK(DestroyWindow(edit));
    return 42;
}
