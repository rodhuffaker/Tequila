/* Brush patterns and pen styles: hatch brushes and pattern brushes tiled
 * from the brush origin, patterns under Rectangle/Ellipse/PatBlt, and dashed
 * and dotted pens. Returns 0 if every check passes, else 1 + the line of the
 * first that failed. */
#include <windows.h>

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)
#define WHITE 0xFFFFFF
#define BLACK 0x000000
#define RED   0x0000FF
#define BLUE  0xFF0000
#define GREEN 0x00FF00

static void clear(HDC dc) {
    RECT all = {0, 0, 200, 100};
    FillRect(dc, &all, (HBRUSH)GetStockObject(WHITE_BRUSH));
}

unsigned entry(void) {
    HDC dc = CreateCompatibleDC(0);
    HBITMAP bmp = CreateCompatibleBitmap(dc, 200, 100);
    SelectObject(dc, bmp);
    clear(dc);

    /* A horizontal hatch: one line in eight, the rest the background color. */
    HBRUSH hatch = CreateHatchBrush(HS_HORIZONTAL, RED);
    CHECK(hatch != 0);
    SetBkColor(dc, GREEN);                               /* OPAQUE: the gaps are green */
    RECT r = {0, 0, 24, 16};
    CHECK(FillRect(dc, &r, hatch));
    CHECK(GetPixel(dc, 5, 4) == RED && GetPixel(dc, 5, 12) == RED);   /* rows 4 and 12 */
    CHECK(GetPixel(dc, 5, 3) == GREEN && GetPixel(dc, 5, 0) == GREEN);
    CHECK(GetPixel(dc, 30, 4) == WHITE);                 /* outside the rectangle */
    clear(dc);
    SetBkMode(dc, TRANSPARENT);                          /* the gaps are left as they were */
    FillRect(dc, &r, hatch);
    CHECK(GetPixel(dc, 5, 4) == RED && GetPixel(dc, 5, 3) == WHITE);
    SetBkMode(dc, OPAQUE);

    /* Diagonals and a cross. */
    clear(dc);
    HBRUSH diag = CreateHatchBrush(HS_FDIAGONAL, BLUE);
    FillRect(dc, &r, diag);
    CHECK(GetPixel(dc, 3, 3) == BLUE && GetPixel(dc, 11, 3) == BLUE && GetPixel(dc, 4, 3) != BLUE);
    CHECK(CreateHatchBrush(9, RED) == 0);                /* not a style */

    /* A pattern brush from a bitmap: 8 by 8, red at the corner, blue elsewhere. */
    HDC tile = CreateCompatibleDC(0);
    HBITMAP tb = CreateCompatibleBitmap(tile, 8, 8);
    SelectObject(tile, tb);
    RECT t = {0, 0, 8, 8};
    FillRect(tile, &t, CreateSolidBrush(BLUE));
    SetPixel(tile, 0, 0, RED);
    HBRUSH pat = CreatePatternBrush(tb);
    CHECK(pat != 0);
    clear(dc);
    RECT area = {10, 10, 50, 40};
    FillRect(dc, &area, pat);
    CHECK(GetPixel(dc, 10, 10) == BLUE);                 /* tiled from the origin (0,0): 10 is 2 into the tile */
    CHECK(GetPixel(dc, 16, 16) == RED && GetPixel(dc, 24, 16) == RED && GetPixel(dc, 16, 24) == RED);
    CHECK(GetPixel(dc, 17, 16) == BLUE);
    /* The brush origin moves the tiling. */
    clear(dc);
    POINT before;
    CHECK(SetBrushOrgEx(dc, 3, 5, &before) && before.x == 0 && before.y == 0);
    FillRect(dc, &area, pat);
    CHECK(GetPixel(dc, 11, 13) == RED && GetPixel(dc, 16, 16) == BLUE);
    SetBrushOrgEx(dc, 0, 0, 0);

    /* The brush is a copy: deleting the bitmap does not spoil it. */
    SelectObject(tile, GetStockObject(BLACK_BRUSH));
    DeleteDC(tile);
    DeleteObject(tb);
    clear(dc);
    FillRect(dc, &area, pat);
    CHECK(GetPixel(dc, 16, 16) == RED);

    /* Shapes fill with a pattern. */
    clear(dc);
    SelectObject(dc, pat);
    SelectObject(dc, GetStockObject(NULL_PEN));
    Rectangle(dc, 10, 10, 50, 40);
    CHECK(GetPixel(dc, 16, 16) == RED && GetPixel(dc, 17, 16) == BLUE);
    clear(dc);
    Ellipse(dc, 8, 8, 56, 56);
    CHECK(GetPixel(dc, 32, 32) != WHITE && GetPixel(dc, 8, 8) == WHITE);   /* filled inside, corner untouched */
    clear(dc);
    PatBlt(dc, 8, 8, 16, 16, PATCOPY);
    CHECK(GetPixel(dc, 8, 8) == RED && GetPixel(dc, 9, 8) == BLUE && GetPixel(dc, 24, 24) == WHITE);

    /* GetObject says what kind of brush it is. */
    LOGBRUSH lb;
    CHECK(GetObjectA(hatch, sizeof lb, &lb) == sizeof lb && lb.lbStyle == BS_HATCHED && lb.lbHatch == HS_HORIZONTAL);
    CHECK(GetObjectA(pat, sizeof lb, &lb) == sizeof lb && lb.lbStyle == BS_PATTERN);
    LOGBRUSH make = {BS_HATCHED, BLUE, HS_VERTICAL};
    HBRUSH indirect = CreateBrushIndirect(&make);
    clear(dc);
    FillRect(dc, &r, indirect);
    CHECK(GetPixel(dc, 4, 2) == BLUE && GetPixel(dc, 3, 2) != BLUE);

    /* Dashed and dotted pens. */
    clear(dc);
    SelectObject(dc, GetStockObject(NULL_BRUSH));
    HPEN dash = CreatePen(PS_DASH, 1, BLACK);
    SelectObject(dc, dash);
    MoveToEx(dc, 0, 50, 0);
    LineTo(dc, 40, 50);
    int on = 0;
    for (int x = 0; x < 40; x++) if (GetPixel(dc, x, 50) == BLACK) on++;
    CHECK(on > 20 && on < 35);                           /* dashes and gaps */
    CHECK(GetPixel(dc, 0, 50) == BLACK && GetPixel(dc, 10, 50) == WHITE);   /* 9 drawn, then 3 gaps */
    HPEN dot = CreatePen(PS_DOT, 1, BLACK);
    SelectObject(dc, dot);
    MoveToEx(dc, 0, 60, 0);
    LineTo(dc, 40, 60);
    CHECK(GetPixel(dc, 0, 60) == BLACK && GetPixel(dc, 3, 60) == WHITE && GetPixel(dc, 6, 60) == BLACK);
    HPEN solid = CreatePen(PS_SOLID, 1, BLACK);
    SelectObject(dc, solid);
    MoveToEx(dc, 0, 70, 0);
    LineTo(dc, 40, 70);
    on = 0;
    for (int x = 0; x < 40; x++) if (GetPixel(dc, x, 70) == BLACK) on++;
    CHECK(on == 40);
    LOGPEN lp = {PS_DOT, {1, 0}, GREEN};
    HPEN indirect_pen = CreatePenIndirect(&lp);
    CHECK(indirect_pen != 0);
    SelectObject(dc, indirect_pen);
    MoveToEx(dc, 0, 80, 0);
    LineTo(dc, 20, 80);
    CHECK(GetPixel(dc, 0, 80) == GREEN && GetPixel(dc, 3, 80) == WHITE);
    return 0;
}
