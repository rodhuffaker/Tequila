# pe fixtures

Freestanding PE32+ executables built by MinGW-w64 (an independent Windows
x86-64 toolchain), used to test image mapping and entry-point execution
against files Tequila did not produce. Sources are the `.c` files; the
`.exe` files are committed so tests need no cross compiler, and are rebuilt
with `tools/build-pe-fixtures.sh`.

| fixture | what it checks |
| --- | --- |
| `entry_const` | entry point runs and its 32-bit return value is preserved |
| `entry_reloc` | absolute addresses in `.data` are correct only if base relocations were applied |
| `entry_stack` | the guest stack is the size the header asks for, aligned, and writable end to end |
| `entry_imports` | calls `ExitProcess(3)`, then would return 0: exit-through-an-import, or an unresolved import when nothing implements it |
| `entry_import_calls` | calls two imports (0 and 7 arguments) through a real IAT, so binding, stubs and stack arguments are exercised end to end |
| `entry_exit` | `ExitProcess` from several frames deep: the exit code is its argument, and nothing after it runs |
| `entry_imports_multi` | imports from three DLLs; the parser must agree with `objdump` |

None of them use the C runtime: the entry point is `entry`, not
`mainCRTStartup`, since the CRT needs imports and a TEB.

Each `.exe` also has a `.imports` file: its import table as reported by
binutils' `objdump -p` (`<dll> iat=<FirstThunk RVA>`, then one
`<function> hint=<n>` line each). The parser's tests compare against it, so
Tequila's reading of an import table is checked against a tool it does not
share code with.
