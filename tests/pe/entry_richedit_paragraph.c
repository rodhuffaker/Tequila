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


int entry(void) {
    HWND e = CreateWindowExW(0, L"RichEdit20W", L"", WS_POPUP, 0,0,100,100,0,0,GetModuleHandleW(0),0);
    CHECK(e);
    SendMessageW(e, WM_SETTEXT, 0, (LPARAM)L"one\ntwo\n");
    PARAFORMAT2 p = {0};
    p.cbSize = sizeof(p);
    p.dwMask = PFM_ALIGNMENT | PFM_STARTINDENT | PFM_RIGHTINDENT | PFM_OFFSET | PFM_TABSTOPS;
    p.wAlignment = PFA_CENTER;
    p.dxStartIndent = 720; p.dxRightIndent = 120; p.dxOffset = -240;
    p.cTabCount = 2; p.rgxTabs[0] = 720; p.rgxTabs[1] = 1440;
    SendMessageW(e, EM_SETSEL, 1, 4); /* Ends just after newline: first paragraph only. */
    CHECK(SendMessageW(e, EM_SETPARAFORMAT, 0, (LPARAM)&p));
    PARAFORMAT got = {0}; got.cbSize = sizeof(got);
    SendMessageW(e, EM_SETSEL, 2, 2);
    CHECK(SendMessageW(e, EM_GETPARAFORMAT, 0, (LPARAM)&got) == p.dwMask);
    CHECK(got.wAlignment == PFA_CENTER && got.dxStartIndent == 720 && got.dxOffset == -240);
    CHECK(got.cTabCount == 2 && got.rgxTabs[1] == 1440);
    SendMessageW(e, EM_SETSEL, 4, 4);
    SendMessageW(e, EM_GETPARAFORMAT, 0, (LPARAM)&got);
    CHECK(got.wAlignment == PFA_LEFT && got.dxStartIndent == 0);
    SendMessageW(e, EM_SETSEL, 0, 7);
    SendMessageW(e, EM_GETPARAFORMAT, 0, (LPARAM)&got);
    CHECK(!(got.dwMask & PFM_ALIGNMENT) && !(got.dwMask & PFM_TABSTOPS));
    CHECK(got.wAlignment == PFA_CENTER);
    /* Partial mask affects both paragraphs, preserving their distinct indents. */
    p.dwMask = PFM_ALIGNMENT; p.wAlignment = PFA_RIGHT;
    CHECK(SendMessageW(e, EM_SETPARAFORMAT, 0, (LPARAM)&p));
    /* Splitting the first paragraph inherits its format. */
    SendMessageW(e, EM_SETSEL, 1, 1);
    SendMessageW(e, EM_REPLACESEL, 0, (LPARAM)L"\n");
    SendMessageW(e, EM_GETPARAFORMAT, 0, (LPARAM)&got);
    CHECK(got.wAlignment == PFA_RIGHT && got.dxStartIndent == 720);
    /* Joining the split paragraphs keeps the first paragraph's properties. */
    SendMessageW(e, EM_SETSEL, 1, 2);
    SendMessageW(e, EM_REPLACESEL, 0, (LPARAM)L"");
    SendMessageW(e, EM_GETPARAFORMAT, 0, (LPARAM)&got);
    CHECK(got.dxStartIndent == 720 && got.wAlignment == PFA_RIGHT);
    p.dwMask = PFM_OFFSETINDENT; p.dxStartIndent = 120;
    CHECK(SendMessageW(e, EM_SETPARAFORMAT, 0, (LPARAM)&p));
    SendMessageW(e, EM_GETPARAFORMAT, 0, (LPARAM)&got);
    CHECK(got.dxStartIndent == 840 && got.dxOffset == -240);
    /* Formatting the final empty paragraph survives streaming. */
    SendMessageW(e, EM_SETSEL, 8, 8);
    p.dwMask = PFM_ALIGNMENT; p.wAlignment = PFA_CENTER;
    CHECK(SendMessageW(e, EM_SETPARAFORMAT, 0, (LPARAM)&p));
    EDITSTREAM es = {0}; es.pfnCallback = write_stream;
    CHECK(SendMessageW(e, EM_STREAMOUT, SF_RTF, (LPARAM)&es) && !es.dwError);
    CHECK(contains("\\pard\\qr\\li600\\ri120\\fi240\\tx720\\tx1440"));
    CHECK(contains("\\pard\\qc\\li0\\ri0\\fi0"));
    p.cbSize = 12;
    CHECK(!SendMessageW(e, EM_SETPARAFORMAT, 0, (LPARAM)&p));
    CHECK(!SendMessageW(e, EM_GETPARAFORMAT, 0, (LPARAM)&p));
    p.cbSize = sizeof(p); p.dwMask = PFM_TABSTOPS; p.cTabCount = 33;
    CHECK(!SendMessageW(e, EM_SETPARAFORMAT, 0, (LPARAM)&p));
    /* Text replacement resets paragraph state. */
    SendMessageW(e, WM_SETTEXT, 0, (LPARAM)L"reset");
    SendMessageW(e, EM_GETPARAFORMAT, 0, (LPARAM)&got);
    CHECK(got.wAlignment == PFA_LEFT && got.cTabCount == 0);
    CHECK(DestroyWindow(e));
    return 42;
}
