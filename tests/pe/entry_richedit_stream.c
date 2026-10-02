#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <richedit.h>
#include <stddef.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
_Static_assert(offsetof(EDITSTREAM, pfnCallback) == 12, "MinGW EDITSTREAM packing");

static const BYTE source[] = "{\\rtf1\\ansi Hello\\par world}";
static BYTE output[256];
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

static DWORD CALLBACK fail_stream(DWORD_PTR cookie, LPBYTE buffer, LONG count, LONG *done) {
    (void)cookie; (void)buffer; (void)count;
    *done = 0;
    return ERROR_WRITE_FAULT;
}

int entry(void) {
    HWND edit = CreateWindowExW(0, L"RichEdit20W", L"", WS_POPUP,
                                0, 0, 100, 100, NULL, NULL, GetModuleHandleW(NULL), NULL);
    if (!edit) return 101;
    EDITSTREAM es = {0};
    es.pfnCallback = read_stream;
    LRESULT streamed = SendMessageW(edit, EM_STREAMIN, SF_RTF, (LPARAM)&es);
    if (streamed != 11 || es.dwError != 0) return 102;
    WCHAR text[32] = {0};
    if (GetWindowTextW(edit, text, 32) != 11) return 103;
    if (text[0] != L'H' || text[4] != L'o' || text[5] != L'\n' || text[6] != L'w') return 104;
    es.dwError = 0;
    es.pfnCallback = write_stream;
    if (SendMessageW(edit, EM_STREAMOUT, SF_RTF, (LPARAM)&es) == 0 || es.dwError != 0) return 105;
    if (output_len <= 8 || output[0] != '{' || output[1] != '\\') return 106;
    es.dwError = 0;
    es.pfnCallback = fail_stream;
    SendMessageW(edit, EM_STREAMOUT, SF_RTF, (LPARAM)&es);
    if (es.dwError != ERROR_WRITE_FAULT) return 107;
    CHECK(DestroyWindow(edit));
    return 42;
}
