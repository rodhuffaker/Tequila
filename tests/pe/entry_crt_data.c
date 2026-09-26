/* Imported data symbols (TQ71): `msvcrt.dll` exports `__initenv`, `_fmode`
 * and `_commode` as plain variables, not functions -- found the first time a
 * normally linked MinGW C++ program crashed writing through one during its
 * own CRT startup (modern MinGW headers instead call an accessor function,
 * `__p__fmode()` and kin, for these same variables, but a program's compiled
 * CRT startup object references the raw variables directly). Checks that
 * each starts somewhere real (not a stub, which would crash), `_fmode` and
 * `_commode` begin at Windows' own documented defaults, and a write through
 * one is visible on a later read. Returns 0 if every check passes, else
 * 1 + the line of the first that failed. */
/* `dllimport` makes the compiler emit the indirection itself (`[rip+X];
 * mov reg, [reg]`), resolved by the import library at link time; a plain
 * `extern` instead relies on the linker's "auto-import" fallback, which
 * needs runtime pseudo-relocation support this freestanding build has no
 * room for. */
extern __declspec(dllimport) char **__initenv;
extern __declspec(dllimport) int _fmode, _commode;

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)

unsigned entry(void) {
    CHECK(_fmode == 0x4000);   /* _O_TEXT, the documented default */
    CHECK(_commode == 0);      /* do not commit, the documented default */

    __initenv = (char **)0x1234;
    CHECK(__initenv == (char **)0x1234);

    _fmode = 0x8000;           /* _O_BINARY */
    CHECK(_fmode == 0x8000);

    _commode = 1;
    CHECK(_commode == 1);
    return 0;
}
