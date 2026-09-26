/* `fputc`, `fputs`, `vfprintf`, `_lock`/`_unlock` and `_errno`: found in
 * that order, still bringing up the same normally linked MinGW C++ program
 * (after `__iob_func` and imported data symbols). `fputc`/`fputs`/
 * `vfprintf` reach the real host stream through the same stream
 * identification `fwrite` already established; `_lock`/`_unlock` are the C
 * runtime's own internal locks, recursive on the same thread like a
 * critical section; `_errno` is a per-thread cell. `fprintf` (the raw
 * vararg form, as opposed to `vfprintf`'s caller-built `va_list`) is
 * deliberately not implemented or exercised here: see
 * `docs/BEHAVIOR_LEDGER.md`. Returns 0 if every internal check passes, else
 * 1 + the line of the first that failed. */
typedef unsigned long long size_t64;
typedef void FILE;
typedef char *va_list;

extern FILE *__cdecl __acrt_iob_func(unsigned index);
extern int __cdecl fputc(int c, FILE *stream);
extern int __cdecl fputs(const char *s, FILE *stream);
extern int __cdecl vfprintf(FILE *stream, const char *format, va_list arglist);
extern void __cdecl _lock(int locknum);
extern void __cdecl _unlock(int locknum);
extern int *__cdecl _errno(void);

#define CHECK(c) do { if (!(c)) return 1 + __LINE__; } while (0)
#define EOF (-1)

static int vwrap(FILE *stream, const char *fmt, ...) {
    va_list ap;
    __builtin_va_start(ap, fmt);
    int r = vfprintf(stream, fmt, ap);
    __builtin_va_end(ap);
    return r;
}

unsigned entry(void) {
    FILE *out = __acrt_iob_func(1);
    FILE *err = __acrt_iob_func(2);
    FILE *in = __acrt_iob_func(0);

    CHECK(fputc('a', out) == 'a');
    CHECK(fputs("bc\n", out) == 0);
    CHECK(vwrap(out, "%d-%s\n", 7, "x") >= 0);
    CHECK(vwrap(err, "e%d\n", 9) >= 0);

    /* Neither reaches an unrecognized stream. */
    CHECK(fputc('z', in) == EOF);
    CHECK(fputs("no\n", in) == EOF);
    CHECK(vwrap(in, "no\n") < 0);

    /* _lock/_unlock: recursive on the same thread (a second, nested lock
     * does not hang), a distinct lock number is independent. */
    _lock(0);
    _lock(0);
    _lock(1);
    _unlock(1);
    _unlock(0);
    _unlock(0);

    /* _errno: a real, writable cell, stable across calls. */
    int *e = _errno();
    CHECK(e != 0);
    *e = 42;
    CHECK(*_errno() == 42);
    CHECK(*e == 42);

    return 0;
}
