/* More GDI: RECT arithmetic, a DC's modes, polygons, rounded rectangles and
 * arcs, InvertRect/FrameRect/DrawEdge, and bitmaps to and from memory
 * (StretchBlt, StretchDIBits, GetDIBits/SetDIBits, CreateDIBSection). Returns 0
 * if every check passes, else 1 + the line of the first that failed. */
#include <windows.h>

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)
#define WHITE 0xFFFFFF
#define BLACK 0x000000
#define RED   0x0000FF   /* COLORREF is 0x00BBGGRR */

static void clear(HDC dc) {
    RECT all = {0, 0, 200, 100};
    FillRect(dc, &all, (HBRUSH)GetStockObject(WHITE_BRUSH));
}

unsigned entry(void) {
    /* RECT arithmetic. */
    RECT a, b, c;
    CHECK(SetRect(&a, 10, 10, 30, 40) && a.left == 10 && a.bottom == 40);
    CHECK(InflateRect(&a, 2, 3) && a.left == 8 && a.top == 7 && a.right == 32 && a.bottom == 43);
    CHECK(OffsetRect(&a, -8, -7) && a.left == 0 && a.top == 0 && a.right == 24 && a.bottom == 36);
    POINT in = {5, 5}, out = {24, 5};
    CHECK(PtInRect(&a, in) && !PtInRect(&a, out));               /* right is outside */
    SetRect(&b, 20, 30, 50, 60);
    CHECK(UnionRect(&c, &a, &b) && c.left == 0 && c.top == 0 && c.right == 50 && c.bottom == 60);
    CHECK(IntersectRect(&c, &a, &b) && c.left == 20 && c.top == 30);
    RECT full = {0, 0, 10, 10}, left = {0, 0, 4, 10};
    CHECK(SubtractRect(&c, &full, &left) && c.left == 4 && c.right == 10 && c.top == 0 && c.bottom == 10);
    CHECK(!IsRectEmpty(&a) && SetRectEmpty(&c) && IsRectEmpty(&c));
    CopyRect(&c, &a);
    CHECK(EqualRect(&a, &c) && !EqualRect(&a, &b));

    HDC dc = CreateCompatibleDC(0);
    HBITMAP bmp = CreateCompatibleBitmap(dc, 200, 100);
    SelectObject(dc, bmp);
    clear(dc);

    /* Modes. */
    CHECK(GetBkColor(dc) == WHITE && GetTextColor(dc) == BLACK && GetBkMode(dc) == OPAQUE);
    CHECK(SetBkColor(dc, RED) == WHITE && GetBkColor(dc) == RED);
    CHECK(GetROP2(dc) == R2_COPYPEN && SetROP2(dc, R2_XORPEN) == R2_COPYPEN && GetROP2(dc) == R2_XORPEN);
    SetROP2(dc, R2_COPYPEN);
    CHECK(GetPolyFillMode(dc) == ALTERNATE && SetPolyFillMode(dc, WINDING) == ALTERNATE);
    SetPolyFillMode(dc, ALTERNATE);
    CHECK(GetStretchBltMode(dc) == BLACKONWHITE);

    HBRUSH red = CreateSolidBrush(RED);
    SelectObject(dc, red);
    SelectObject(dc, GetStockObject(BLACK_PEN));

    /* Polygon: a filled triangle with a black edge. */
    POINT tri[3] = {{10, 10}, {40, 10}, {10, 40}};
    CHECK(Polygon(dc, tri, 3));
    CHECK(GetPixel(dc, 15, 15) == RED);                          /* inside */
    CHECK(GetPixel(dc, 25, 10) == BLACK);                        /* the top edge */
    CHECK(GetPixel(dc, 35, 35) == WHITE);                        /* outside */
    /* A polyline is not filled and moves the current position. */
    clear(dc);
    POINT line[3] = {{60, 10}, {90, 10}, {90, 40}};
    MoveToEx(dc, 50, 50, 0);
    CHECK(Polyline(dc, line, 3));
    CHECK(GetPixel(dc, 75, 10) == BLACK && GetPixel(dc, 90, 40) == BLACK && GetPixel(dc, 75, 25) == WHITE);
    POINT more[2] = {{100, 50}, {120, 50}};
    MoveToEx(dc, 100, 50, 0);
    CHECK(PolylineTo(dc, more + 1, 1));
    POINT pos;
    CHECK(GetCurrentPositionEx(dc, &pos) && pos.x == 120 && pos.y == 50);

    /* RoundRect, Arc, Pie, Chord. */
    clear(dc);
    CHECK(RoundRect(dc, 10, 10, 50, 40, 16, 16));
    CHECK(GetPixel(dc, 10, 10) == WHITE);                        /* the corner is cut */
    CHECK(GetPixel(dc, 30, 25) == RED && GetPixel(dc, 30, 10) == BLACK);
    clear(dc);
    CHECK(Arc(dc, 10, 10, 50, 50, 50, 30, 30, 10));               /* the upper right quarter */
    CHECK(GetPixel(dc, 49, 30) == BLACK && GetPixel(dc, 30, 30) == WHITE && GetPixel(dc, 15, 45) == WHITE);
    clear(dc);
    CHECK(Pie(dc, 10, 10, 50, 50, 50, 30, 30, 10));
    CHECK(GetPixel(dc, 40, 20) == RED && GetPixel(dc, 15, 45) == WHITE);
    clear(dc);
    CHECK(Chord(dc, 10, 10, 50, 50, 50, 30, 30, 10));
    CHECK(GetPixel(dc, 42, 20) == RED && GetPixel(dc, 32, 28) == WHITE);   /* the segment beyond the chord is filled; the rest is not */

    /* InvertRect, FrameRect, DrawFocusRect. */
    clear(dc);
    RECT box = {10, 10, 20, 20};
    CHECK(InvertRect(dc, &box) && GetPixel(dc, 15, 15) == BLACK && GetPixel(dc, 25, 15) == WHITE);
    InvertRect(dc, &box);
    CHECK(GetPixel(dc, 15, 15) == WHITE);
    CHECK(FrameRect(dc, &box, (HBRUSH)GetStockObject(BLACK_BRUSH)));
    CHECK(GetPixel(dc, 10, 15) == BLACK && GetPixel(dc, 15, 15) == WHITE && GetPixel(dc, 19, 15) == BLACK);
    clear(dc);
    DrawFocusRect(dc, &box);
    int dots = 0;
    for (int x = 10; x < 20; x++) if (GetPixel(dc, x, 10) == BLACK) dots++;
    CHECK(dots == 5);                                            /* every other pixel */
    DrawFocusRect(dc, &box);
    CHECK(GetPixel(dc, 10, 10) == WHITE && GetPixel(dc, 12, 10) == WHITE);   /* again takes it away */

    /* DrawEdge: raised is light on top, dark below; BF_ADJUST shrinks the rectangle. */
    clear(dc);
    RECT edge = {30, 30, 60, 50};
    CHECK(DrawEdge(dc, &edge, EDGE_RAISED, BF_RECT | BF_ADJUST | BF_MIDDLE));
    CHECK(GetPixel(dc, 40, 30) == GetSysColor(COLOR_BTNHIGHLIGHT));
    CHECK(GetPixel(dc, 40, 49) == GetSysColor(COLOR_3DDKSHADOW));
    CHECK(GetPixel(dc, 40, 40) == GetSysColor(COLOR_BTNFACE));
    CHECK(edge.left == 32 && edge.top == 32 && edge.right == 58 && edge.bottom == 48);
    RECT ctrl = {70, 30, 100, 50};
    CHECK(DrawFrameControl(dc, &ctrl, DFC_BUTTON, DFCS_BUTTONPUSH));
    CHECK(GetPixel(dc, 85, 30) == GetSysColor(COLOR_BTNHIGHLIGHT));

    /* StretchBlt: a 2 by 2 bitmap to 4 by 4. */
    HDC small = CreateCompatibleDC(0);
    HBITMAP tiny = CreateCompatibleBitmap(small, 2, 2);
    SelectObject(small, tiny);
    SetPixel(small, 0, 0, RED);
    SetPixel(small, 1, 0, 0x00FF00);
    SetPixel(small, 0, 1, 0xFF0000);
    SetPixel(small, 1, 1, WHITE);
    clear(dc);
    CHECK(StretchBlt(dc, 100, 10, 4, 4, small, 0, 0, 2, 2, SRCCOPY));
    CHECK(GetPixel(dc, 100, 10) == RED && GetPixel(dc, 101, 11) == RED);
    CHECK(GetPixel(dc, 102, 10) == 0x00FF00 && GetPixel(dc, 100, 12) == 0xFF0000 && GetPixel(dc, 103, 13) == WHITE);
    CHECK(GetPixel(dc, 104, 10) == WHITE);                       /* nothing beyond */
    CHECK(StretchBlt(dc, 100, 30, 4, 4, small, 2, 0, -2, 2, SRCCOPY));   /* mirrored: a negative source width */
    CHECK(GetPixel(dc, 100, 30) == 0x00FF00 && GetPixel(dc, 103, 30) == RED);

    /* DIBs: a 2 by 2, 24-bit, bottom-up picture (rows padded to 4 bytes). */
    struct { BITMAPINFOHEADER h; } info = {{sizeof(BITMAPINFOHEADER), 2, 2, 1, 24, BI_RGB, 0, 0, 0, 0, 0}};
    unsigned char rows[16] = {
        0xFF, 0x00, 0x00,  0x00, 0xFF, 0x00,  0, 0,    /* bottom row: blue, green (B,G,R) */
        0x00, 0x00, 0xFF,  0xFF, 0xFF, 0xFF,  0, 0,    /* top row: red, white */
    };
    clear(dc);
    CHECK(StretchDIBits(dc, 120, 10, 4, 4, 0, 0, 2, 2, rows, (BITMAPINFO *)&info, DIB_RGB_COLORS, SRCCOPY) == 2);
    CHECK(GetPixel(dc, 120, 10) == RED && GetPixel(dc, 122, 10) == WHITE);
    CHECK(GetPixel(dc, 120, 12) == 0xFF0000 && GetPixel(dc, 122, 12) == 0x00FF00);
    /* SetDIBits into a bitmap, then GetDIBits back out: the same bytes. */
    HBITMAP two = CreateCompatibleBitmap(dc, 2, 2);
    CHECK(SetDIBits(dc, two, 0, 2, rows, (BITMAPINFO *)&info, DIB_RGB_COLORS) == 2);
    unsigned char back[16] = {0};
    CHECK(GetDIBits(dc, two, 0, 2, back, (BITMAPINFO *)&info, DIB_RGB_COLORS) == 2);
    for (int i = 0; i < 16; i++) CHECK(back[i] == rows[i]);
    HBITMAP made = CreateDIBitmap(dc, &info.h, CBM_INIT, rows, (BITMAPINFO *)&info, DIB_RGB_COLORS);
    CHECK(made != 0);
    SelectObject(small, made);
    CHECK(GetPixel(small, 0, 0) == RED && GetPixel(small, 1, 1) == 0x00FF00);

    /* A DIB section: its memory is the bitmap. */
    BITMAPINFO section = {{sizeof(BITMAPINFOHEADER), 8, -8, 1, 32, BI_RGB, 0, 0, 0, 0, 0}};   /* top-down */
    unsigned *pixels = 0;
    HBITMAP dib = CreateDIBSection(dc, &section, DIB_RGB_COLORS, (void **)&pixels, 0, 0);
    CHECK(dib != 0 && pixels != 0);
    pixels[0] = 0x0000FF00;                                      /* 0x00RRGGBB: green, top left */
    pixels[8 * 8 - 1] = 0x00FF0000;                              /* red, bottom right */
    HDC memdc = CreateCompatibleDC(0);
    SelectObject(memdc, dib);
    CHECK(GetPixel(memdc, 0, 0) == 0x00FF00 && GetPixel(memdc, 7, 7) == RED);   /* what was written to memory */
    RECT paint = {2, 2, 4, 4};
    FillRect(memdc, &paint, red);
    CHECK(pixels[2 * 8 + 2] == 0x00FF0000 && pixels[3 * 8 + 3] == 0x00FF0000);  /* what was drawn is in memory */
    CHECK(pixels[0] == 0x0000FF00);                              /* and the rest stayed */
    clear(dc);
    CHECK(BitBlt(dc, 150, 10, 8, 8, memdc, 0, 0, SRCCOPY));
    CHECK(GetPixel(dc, 150, 10) == 0x00FF00 && GetPixel(dc, 152, 12) == RED);
    return 0;
}
