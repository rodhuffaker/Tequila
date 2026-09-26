/* `__iob_func`, the classic pre-UCRT accessor for the standard streams
 * (found bringing up a normally linked MinGW C++ program's own CRT startup,
 * which calls it internally regardless of what a user's `#include <stdio.h>`
 * would macro-expand to). Unlike `__acrt_iob_func` (one call per stream),
 * `__iob_func` returns only the base of an array; the caller computes each
 * stream's address itself as `base + index * sizeof(FILE)`, using the real,
 * classic (non-UCRT, `_WIN64`) 48-byte `struct _iobuf` layout mingw-w64's
 * own headers declare, exactly as this fixture does. Writes to the real
 * host stdout and stderr through `fwrite`; the CLI test checks the bytes
 * that reached them. Returns 0 if every internal check passes, else
 * 1 + the line of the first that failed. */
typedef unsigned long long size_t64;
typedef void FILE;

extern FILE *__cdecl __iob_func(void);
extern size_t64 __cdecl fwrite(const void *buffer, size_t64 size, size_t64 count, FILE *stream);

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)
#define IOB_SIZE 48

unsigned entry(void) {
    char *base = (char *)__iob_func();
    CHECK(base != 0);

    FILE *out = (FILE *)(base + 1 * IOB_SIZE);
    FILE *err = (FILE *)(base + 2 * IOB_SIZE);

    CHECK(fwrite("out\n", 1, 4, out) == 4);
    CHECK(fwrite("err\n", 1, 4, err) == 4);

    /* stdin (index 0) is not a writable target: silently writes nothing,
     * matching `__acrt_iob_func`'s own existing precedent. */
    FILE *in = (FILE *)(base + 0 * IOB_SIZE);
    CHECK(fwrite("no\n", 1, 3, in) == 0);
    return 0;
}
