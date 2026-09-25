# Wine Clock (clock.exe)

The third milestone program (TQ58): Wine's analog/digital clock, a PE64 GUI
program built by Wine's toolchain. Not copied here (Wine's, LGPL); it is the
file in Debian/Ubuntu's `libwine` package.

| | |
|---|---|
| Source | `libwine` 9.0~repack-4build3, `/usr/lib/x86_64-linux-gnu/wine/x86_64-windows/clock.exe` |
| Run | copy it to a directory of its own, then `tequila run --display linux clock.exe` |

## What it needed that Tequila lacked

`GetLocalTime`/`GetSystemTime`, `GetDateFormatW`/`GetTimeFormatW` (en-US
pictures only), a host time-zone hook (`HostClock`), `CreateFontIndirect`,
`GetTextExtentPointA/W`, `SetViewportOrgEx`, `OffsetWindowOrgEx`,
`CreateRectRgn`/`CreateEllipticRgn`/`OffsetRgn`, `SetWindowRgn`,
`MapWindowPoints`; and choosing the right language for a resource (below).

## What it found

Its menu resources are in about thirty languages, Arabic (language 1) listed
first. Asked for "any language", Tequila took the first, so the menus showed
Arabic. It now picks US English, then the neutral resource, then any English,
then the first (`resource::find`, with a unit test).

## Qualification

A person ran it on the real X11 desktop: the clock showed, after the
language fix the menus read as English, and after fonts were sized (TQ65) and
more GDI added (TQ66) it "looked fine". No automated test runs it (the binary
is not in the repository).

## Not covered

The window's elliptical shape (`SetWindowRgn` is accepted and ignored); font
size, weight and face (one font); `ChooseFontW` and `ShellAboutW` (choosing
Font or About stops the program on an unimplemented import); other locales.
