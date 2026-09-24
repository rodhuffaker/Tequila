# Wine Minesweeper (winemine.exe)

The second milestone program (TQ57), and the first one nobody wrote for
Tequila: Wine's Minesweeper clone, a PE64 GUI program built by Wine's
toolchain against `ucrtbase.dll`. The binary is not copied here (it is
Wine's, LGPL); it is the file in Debian/Ubuntu's `libwine` package.

| | |
|---|---|
| Source | `libwine` 9.0~repack-4build3, `/usr/lib/x86_64-linux-gnu/wine/x86_64-windows/winemine.exe` |
| SHA-256 | `89fd6f1d5d322661f8799abd20d3ddea751eb322ce9eaf96ba41a9176048be09` |
| Imports | advapi32, comctl32, gdi32, kernel32, ntdll, ucrtbase, user32 |

## Run it

Copy it to a directory of its own first. Run from Wine's directory, Tequila
treats Wine's own system DLLs beside it as the application's modules and
tries to load them.

    tequila run --display linux winemine.exe

## What it needed that Tequila lacked

- A thread environment block: the program reads `gs:[0x30]` and the PEB from
  its first instructions and segfaulted without one.
- A C runtime (`ucrtbase.dll`/`msvcrt.dll`): startup hooks, `printf`'s engine
  (`__stdio_common_vsprintf`, `_vsnprintf`), memory and string functions,
  `rand`, `_time64`, `getenv`, `fwrite` to stdout/stderr, and math.
- Delay-load imports, bound up front like ordinary ones.
- `LoadBitmapW`/`LoadImageW` (bitmap resources, decoded from their DIBs),
  `RedrawWindow`, `IntersectRect`, monitors, `GetStartupInfo`,
  `InitCommonControls`, `GetProcAddress` (always not found).

## Qualification

A person ran it on the real X11 desktop: it started, and played. There is no
automated test of it (the binary is not in the repository); the parts that
were added for it have their own: the DIB decoder, the printf formatter and
the command-line splitter are unit-tested.

## Not covered

`DelayLoadFailureHook`/`ResolveDelayLoadedAPI` (never called, since delay
imports are bound eagerly); the registry keys it uses for best times were not
checked; nothing was compared with Windows.
