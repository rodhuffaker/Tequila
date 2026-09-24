/* Regions and clipping, on a memory DC: constructors, CombineRgn and the
 * tests on a region, then clip regions that keep drawing inside them, and
 * SaveDC/RestoreDC bringing a clip back. Returns 0 if every check passes,
 * else 1 + the line of the first that failed. */
#include <windows.h>

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)

#define BLACK 0x000000
#define WHITE 0xFFFFFF

static void clear(HDC dc) {
    RECT all = {0, 0, 40, 30};
    FillRect(dc, &all, (HBRUSH)GetStockObject(WHITE_BRUSH));
}
static void ink(HDC dc) {
    RECT all = {0, 0, 40, 30};
    FillRect(dc, &all, (HBRUSH)GetStockObject(BLACK_BRUSH));
}

unsigned entry(void) {
    HRGN a = CreateRectRgn(0, 0, 10, 10);
    HRGN b = CreateRectRgn(5, 5, 15, 15);
    CHECK(a && b);
    RECT box;
    CHECK(GetRgnBox(a, &box) == SIMPLEREGION && box.left == 0 && box.right == 10);

    HRGN r = CreateRectRgn(0, 0, 0, 0);
    CHECK(CombineRgn(r, a, b, RGN_AND) == SIMPLEREGION);       /* the 5..10 square */
    CHECK(GetRgnBox(r, &box) == SIMPLEREGION);
    CHECK(box.left == 5 && box.top == 5 && box.right == 10 && box.bottom == 10);
    CHECK(CombineRgn(r, a, b, RGN_OR) == COMPLEXREGION);
    CHECK(PtInRegion(r, 1, 1) && PtInRegion(r, 12, 12) && !PtInRegion(r, 12, 1));
    CHECK(CombineRgn(r, a, b, RGN_DIFF) == COMPLEXREGION);
    CHECK(PtInRegion(r, 1, 1) && !PtInRegion(r, 7, 7));
    CHECK(CombineRgn(r, a, a, RGN_XOR) == NULLREGION);         /* nothing left */
    CHECK(CombineRgn(r, a, 0, RGN_COPY) == SIMPLEREGION && EqualRgn(r, a));
    CHECK(OffsetRgn(r, 3, 0) == SIMPLEREGION && !EqualRgn(r, a) && PtInRegion(r, 12, 1));
    CHECK(RectInRegion(a, &(RECT){9, 9, 20, 20}) && !RectInRegion(a, &(RECT){10, 0, 20, 20}));
    CHECK(CombineRgn(r, a, b, 99) == ERROR);                    /* not a mode */

    /* Shapes. */
    HRGN round = CreateRoundRectRgn(0, 0, 20, 20, 12, 12);
    CHECK(!PtInRegion(round, 0, 0) && PtInRegion(round, 10, 0) && PtInRegion(round, 10, 10));
    HRGN ell = CreateEllipticRgn(0, 0, 21, 21);
    CHECK(PtInRegion(ell, 10, 10) && !PtInRegion(ell, 0, 0) && !PtInRegion(ell, 20, 20));
    POINT tri[3] = {{0, 0}, {10, 0}, {0, 10}};
    HRGN poly = CreatePolygonRgn(tri, 3, ALTERNATE);
    CHECK(PtInRegion(poly, 1, 1) && !PtInRegion(poly, 8, 8));

    /* Clipping a memory DC. */
    HDC dc = CreateCompatibleDC(0);
    HBITMAP bmp = CreateCompatibleBitmap(dc, 40, 30);
    SelectObject(dc, bmp);
    clear(dc);
    CHECK(SelectClipRgn(dc, ell) == COMPLEXREGION);   /* an ellipse is many spans */
    ink(dc);                                                    /* everything, but only the ellipse takes it */
    CHECK(GetPixel(dc, 10, 10) == BLACK);
    CHECK(GetPixel(dc, 0, 0) == WHITE);
    CHECK(GetPixel(dc, 25, 25) == WHITE);                       /* outside the ellipse's box */
    CHECK(SelectClipRgn(dc, 0) != ERROR);                       /* clip removed */
    ink(dc);
    CHECK(GetPixel(dc, 25, 25) == BLACK);

    /* IntersectClipRect / ExcludeClipRect, GetClipBox. */
    clear(dc);
    CHECK(IntersectClipRect(dc, 5, 5, 25, 20) == SIMPLEREGION);
    CHECK(GetClipBox(dc, &box) == SIMPLEREGION && box.left == 5 && box.top == 5 && box.right == 25 && box.bottom == 20);
    CHECK(ExcludeClipRect(dc, 10, 10, 15, 15) == COMPLEXREGION); /* a hole */
    ink(dc);
    CHECK(GetPixel(dc, 6, 6) == BLACK && GetPixel(dc, 12, 12) == WHITE && GetPixel(dc, 30, 25) == WHITE);
    CHECK(PtVisible(dc, 6, 6) && !PtVisible(dc, 12, 12));

    /* SaveDC / RestoreDC bring the clip back. */
    SelectClipRgn(dc, 0);
    int saved = SaveDC(dc);
    CHECK(saved == 1);
    IntersectClipRect(dc, 0, 0, 5, 5);
    clear(dc);
    ink(dc);
    CHECK(GetPixel(dc, 2, 2) == BLACK && GetPixel(dc, 20, 20) == WHITE);
    CHECK(RestoreDC(dc, -1));
    clear(dc);
    ink(dc);
    CHECK(GetPixel(dc, 20, 20) == BLACK);                       /* the clip is gone again */
    CHECK(!RestoreDC(dc, 5));                                   /* nothing saved there */

    /* FillRgn and FrameRgn. */
    clear(dc);
    FillRgn(dc, a, (HBRUSH)GetStockObject(BLACK_BRUSH));
    CHECK(GetPixel(dc, 3, 3) == BLACK && GetPixel(dc, 12, 3) == WHITE);
    clear(dc);
    FrameRgn(dc, a, (HBRUSH)GetStockObject(BLACK_BRUSH), 1, 1);
    CHECK(GetPixel(dc, 0, 0) == BLACK && GetPixel(dc, 5, 5) == WHITE && GetPixel(dc, 9, 5) == BLACK);

    CHECK(DeleteObject(a) && DeleteObject(b) && DeleteObject(r));
    CHECK(!PtInRegion(a, 1, 1));                                /* deleted */
    return 0;
}
