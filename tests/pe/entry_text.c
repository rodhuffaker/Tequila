/* Fonts and text on a memory DC: CreateFont and what GetTextMetrics, the
 * extents and GetObject say of it, TextOut with alignment, DrawText's
 * layout, GetDeviceCaps and MulDiv. Returns 0 if every check passes, else 1 +
 * the line of the first that failed. */
#include <windows.h>

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)
#define WHITE 0xFFFFFF
#define BLACK 0x000000

/* Whether any pixel in the rectangle is not white. */
static int inked(HDC dc, int l, int t, int r, int b) {
    for (int y = t; y < b; y++)
        for (int x = l; x < r; x++)
            if (GetPixel(dc, x, y) != WHITE) return 1;
    return 0;
}

unsigned entry(void) {
    HDC dc = CreateCompatibleDC(0);
    HBITMAP bmp = CreateCompatibleBitmap(dc, 200, 100);
    SelectObject(dc, bmp);
    RECT all = {0, 0, 200, 100};
    FillRect(dc, &all, (HBRUSH)GetStockObject(WHITE_BRUSH));
    SetTextColor(dc, BLACK);
    SetBkMode(dc, TRANSPARENT);

    /* The device: 96 dpi, and the size arithmetic programs do with it. */
    CHECK(GetDeviceCaps(dc, LOGPIXELSX) == 96 && GetDeviceCaps(dc, LOGPIXELSY) == 96);
    CHECK(GetDeviceCaps(dc, BITSPIXEL) == 32 && GetDeviceCaps(dc, PLANES) == 1);
    CHECK(MulDiv(10, GetDeviceCaps(dc, LOGPIXELSY), 72) == 13);   /* 10 points */
    CHECK(MulDiv(-10, 96, 72) == -13);
    CHECK(MulDiv(3, 1, 2) == 2 && MulDiv(-3, 1, 2) == -2);        /* halves away from zero */
    CHECK(MulDiv(1, 1, 0) == -1);

    /* A monospaced font: 13 pixels of character height is a cell of 16, 8 wide. */
    HFONT font = CreateFontA(-13, 0, 0, 0, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, "Courier New");
    CHECK(font != 0);
    HFONT old = (HFONT)SelectObject(dc, font);
    CHECK(old != 0 && old != font);
    TEXTMETRICA tm;
    CHECK(GetTextMetricsA(dc, &tm));
    CHECK(tm.tmHeight == 16 && tm.tmAscent == 13 && tm.tmDescent == 3);
    CHECK(tm.tmInternalLeading == 3 && tm.tmAveCharWidth == 8 && tm.tmWeight == 400);
    CHECK(tm.tmItalic == 0 && tm.tmUnderlined == 0);
    TEXTMETRICW tmw;
    CHECK(GetTextMetricsW(dc, &tmw) && tmw.tmHeight == 16);
    char face[32];
    CHECK(GetTextFaceA(dc, 32, face) == 12 && face[0] == 'C' && face[10] == 'w' && face[11] == 0);

    SIZE size;
    CHECK(GetTextExtentPoint32A(dc, "hello", 5, &size) && size.cx == 40 && size.cy == 16);
    CHECK(GetTextExtentPoint32A(dc, "", 0, &size) && size.cx == 0);

    LOGFONTA lf;
    CHECK(GetObjectA(font, sizeof lf, &lf) == sizeof lf);
    CHECK(lf.lfHeight == -13 && lf.lfWeight == 400 && lf.lfFaceName[0] == 'C');
    HFONT bold = CreateFontA(-13, 0, 0, 0, FW_BOLD, 1, 1, 0, DEFAULT_CHARSET, 0, 0, 0, 0, "Courier New");
    SelectObject(dc, bold);
    CHECK(GetTextMetricsA(dc, &tm) && tm.tmWeight == 700 && tm.tmItalic == 1 && tm.tmUnderlined == 1);
    CHECK(GetTextExtentPoint32A(dc, "hello", 5, &size) && size.cx == 40);  /* fixed-pitch bold */
    SelectObject(dc, font);

    /* TextOut puts the text where the alignment says. */
    TextOutA(dc, 20, 10, "Hi", 2);                      /* left, top: x 20..36, y 10..26 */
    CHECK(inked(dc, 20, 10, 36, 26));
    CHECK(!inked(dc, 0, 0, 20, 100) && !inked(dc, 37, 0, 200, 100));
    FillRect(dc, &all, (HBRUSH)GetStockObject(WHITE_BRUSH));
    CHECK(SetTextAlign(dc, TA_RIGHT | TA_BOTTOM) == 0 && GetTextAlign(dc) == (TA_RIGHT | TA_BOTTOM));
    TextOutA(dc, 100, 50, "Hi", 2);                     /* ends at x 100, ends at y 50 */
    CHECK(inked(dc, 84, 34, 100, 50) && !inked(dc, 101, 0, 200, 100) && !inked(dc, 0, 51, 200, 100));
    SetTextAlign(dc, TA_LEFT | TA_TOP);
    FillRect(dc, &all, (HBRUSH)GetStockObject(WHITE_BRUSH));

    /* DrawText: extents first, then drawn in the rectangle. */
    RECT calc = {10, 10, 90, 10};
    int h = DrawTextA(dc, "the quick brown fox", -1, &calc, DT_CALCRECT | DT_WORDBREAK);
    CHECK(h == 32);                                       /* 80 pixels is 10 characters: two lines */
    CHECK(calc.left == 10 && calc.right == 90 && calc.bottom == 10 + 32);
    RECT one = {0, 0, 0, 0};
    CHECK(DrawTextA(dc, "abcd", -1, &one, DT_CALCRECT | DT_SINGLELINE) == 16);
    CHECK(one.right == 32 && one.bottom == 16);           /* four 8-pixel characters */

    RECT box = {50, 20, 150, 60};
    CHECK(DrawTextA(dc, "OK", -1, &box, DT_CENTER | DT_VCENTER | DT_SINGLELINE) == 16);
    CHECK(inked(dc, 92, 32, 108, 48));                    /* centered: x 92..108, y 32..48 */
    CHECK(!inked(dc, 0, 0, 92, 100) && !inked(dc, 108, 0, 200, 100) && !inked(dc, 0, 0, 200, 32));

    /* A mnemonic is underlined, and the ampersand is not drawn. */
    FillRect(dc, &all, (HBRUSH)GetStockObject(WHITE_BRUSH));
    RECT menu = {0, 0, 100, 20};
    DrawTextA(dc, "&File", -1, &menu, DT_LEFT | DT_SINGLELINE);
    CHECK(inked(dc, 0, 14, 8, 15));                       /* the line under the F, at ascent + 1 */
    RECT plain = {0, 30, 100, 50};
    DrawTextA(dc, "&File", -1, &plain, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
    CHECK(inked(dc, 0, 30, 8, 46));                       /* the ampersand is drawn now */
    return 0;
}
