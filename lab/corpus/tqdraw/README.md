# Tequila Draw (tqdraw)

The first milestone program: a real GUI program, built with MinGW and using
nothing of Tequila's, run under Tequila (TQ56). It is a small drawing program
written for this corpus, not somebody else's software, so it stands for the
*kind* of program Tequila must run, and it was written to find what Tequila
still lacked.

| | |
|---|---|
| Source | `tqdraw.c`, `tqdraw.h`, `tqdraw.rc` (menu, accelerators, About dialog, string table) |
| Build | `build.sh` (x86_64-w64-mingw32, freestanding, no C runtime; entry `Start`) |
| Binary | `tqdraw.exe`, 9216 bytes |
| SHA-256 | `1a6ceb809b71d198cf4d5296fdcb17b46537e6cc50dbb14cabab00443f69981a` |
| Reproducible | yes (`--no-insert-timestamp`), rebuild and compare the hash |

## What it does

Pencil, line, rectangle and ellipse tools; four colors; one level of Undo; New
behind a Yes/No confirmation; an About dialog; a status line ("Rectangle
color 1 x=.. y=.."); accelerators (Ctrl+N, Ctrl+Z, Ctrl+Q). The drawing is kept
in a memory DC with a compatible bitmap and put on the window with `BitBlt` in
`WM_PAINT`, with the rubber band of the shape being dragged drawn over it.

## What it needed that Tequila lacked

Memory device contexts and bitmaps (`CreateCompatibleDC`,
`CreateCompatibleBitmap`, `SelectObject` of a bitmap, `DeleteDC`), `BitBlt` and
`PatBlt` with the binary and ternary raster operations that need no mask,
`Ellipse`, `CheckMenuRadioItem`, `lstrlenA/W`, `lstrcpyA/W`, `lstrcpynA/W`,
`lstrcatA/W`, `lstrcmpA/W`, `lstrcmpiA/W` and the variadic `wsprintfA/W`.

## Qualification

`the_milestone_drawing_program_is_used_like_a_person_would`
(`crates/tequila-runtime/src/tests.rs`) runs it on the headless display and
uses it as a person does: Tool > Rectangle and Color > Red by keyboard, a
mouse drag, and pixel checks (an outline, not a fill); Ellipse in blue (its
extremes are drawn, its box's corner is not); Ctrl+Z takes the ellipse back
and keeps the rectangle; Help > About opens and Enter closes a dialog; Ctrl+N
asks, Enter answers Yes and the canvas is white again; File > Exit ends the
program with exit code 0.

## Not covered

The status line's text is not compared. The pencil tool and the rubber band
are not asserted. On the real X11 desktop (`tequila run --display linux
lab/corpus/tqdraw/tqdraw.exe`) a person reported that everything works: the
window, the menus, drawing with the mouse, Undo, the About box, New (Yes and
No), the status line and Exit. It was not compared against Windows.
