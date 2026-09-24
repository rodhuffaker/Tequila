# Corpus

Sample PE32+ executables and DLLs used for parser/loader testing and
application qualification. Track exact versions and hashes.

## Programs

| Program | What it is | Where | Shown on X11 |
|---|---|---|---|
| `tqdraw/` | A small drawing program written for this corpus (memory DCs, `BitBlt`, menus, dialogs, `wsprintf`), built with MinGW; the source is here | `lab/corpus/tqdraw` | everything checked by a person (TQ56) |
| `winemine/` | Wine's Minesweeper; not copied, taken from the `libwine` package | `lab/corpus/winemine` | played (TQ57) |
| `clock/` | Wine's clock; not copied, taken from the `libwine` package | `lab/corpus/clock` | ran, menus in English after the language fix (TQ58) |

`tqdraw` has an automated test; the two Wine programs do not, because their
binaries are not in the repository.
