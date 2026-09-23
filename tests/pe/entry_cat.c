/*
 * TQ18: a genuinely useful console program, independent of Tequila and
 * exercising it end to end -- `cat`, concatenating the named files to
 * standard output. Real work, not a self-check: there is no bitmask exit
 * code here, only what a user asked for or a diagnostic about what went
 * wrong.
 *
 * There is no C runtime, so there is no argc/argv either: the command line
 * is read with GetCommandLineA and tokenized by hand (words are separated
 * by spaces and tabs; a double-quoted word may contain either, and a
 * backslash before a quote escapes it -- nothing else is special). This is
 * a simplified rule, not the documented CommandLineToArgvW algorithm, but
 * it is the one `tequila run`'s own quoting (`build_command_line` in
 * crates/tequila-cli/src/run.rs) is written to match; see
 * docs/BEHAVIOR_LEDGER.md.
 *
 * Exit code: the number of names that could not be opened (0 if every one
 * could), or 1 if none were given at all.
 */
#include <stdint.h>

typedef void *HANDLE;
typedef unsigned DWORD;
typedef int BOOL;

__declspec(dllimport) char *__stdcall GetCommandLineA(void);
__declspec(dllimport) HANDLE __stdcall CreateFileA(const char *name, DWORD access, DWORD share, void *sec,
                                                   DWORD disposition, DWORD flags, HANDLE tmpl);
__declspec(dllimport) BOOL __stdcall ReadFile(HANDLE h, void *buf, DWORD n, DWORD *read, void *ov);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *ov);
__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall CloseHandle(HANDLE h);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);

#define GENERIC_READ 0x80000000u
#define OPEN_EXISTING 3
#define INVALID ((HANDLE)(uintptr_t)-1)
#define STD_OUTPUT_HANDLE ((DWORD)-11)
#define STD_ERROR_HANDLE ((DWORD)-12)

static unsigned len(const char *s) {
    unsigned n = 0;
    while (s[n]) n++;
    return n;
}

/* WriteFile is not guaranteed to take everything in one call. */
static void write_all(HANDLE h, const char *buf, unsigned n) {
    DWORD written;
    while (n) {
        if (!WriteFile(h, buf, n, &written, 0) || written == 0) return;
        buf += written;
        n -= written;
    }
}

static void report(const char *prefix, const char *detail) {
    HANDLE err = GetStdHandle(STD_ERROR_HANDLE);
    write_all(err, prefix, len(prefix));
    write_all(err, detail, len(detail));
    write_all(err, "\n", 1);
}

/* Splits `line` into words in place (NUL replaces each separator), skips
 * the first word (the program's own name, as a real argv would), and fills
 * `argv` (up to `max` entries) with the rest. Returns how many it found. */
static unsigned split(char *line, char **argv, unsigned max) {
    unsigned argc = 0;
    int skipped_first = 0;
    while (*line) {
        while (*line == ' ' || *line == '\t') line++;
        if (!*line) break;
        char *word = line;
        char more; /* what follows the word, read before it is overwritten */
        if (*line == '"') {
            char *out = line;
            line++;
            while (*line && *line != '"') {
                if (*line == '\\' && line[1] == '"') line++;
                *out++ = *line++;
            }
            if (*line == '"') line++;
            more = *line;
            *out = 0;
        } else {
            while (*line && *line != ' ' && *line != '\t') line++;
            more = *line;
            *line = 0;
        }
        if (more) line++;
        if (!skipped_first) {
            skipped_first = 1;
            continue;
        }
        if (argc < max) argv[argc++] = word;
    }
    return argc;
}

unsigned entry(void) {
    /* GetCommandLineA's buffer belongs to the process; copy it before
     * tokenizing so a second call still sees it whole. */
    static char line[1024];
    char *original = GetCommandLineA();
    unsigned n = len(original);
    if (n >= sizeof line) n = sizeof(line) - 1;
    for (unsigned i = 0; i < n; i++) line[i] = original[i];
    line[n] = 0;

    char *argv[32];
    unsigned argc = split(line, argv, 32);
    if (argc == 0) {
        report("usage: cat ", "file...");
        ExitProcess(1);
    }

    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    static char buf[65536];
    unsigned failed = 0;
    for (unsigned i = 0; i < argc; i++) {
        HANDLE h = CreateFileA(argv[i], GENERIC_READ, 1, 0, OPEN_EXISTING, 0, 0);
        if (h == INVALID) {
            report("cat: cannot open ", argv[i]);
            failed++;
            continue;
        }
        DWORD got;
        while (ReadFile(h, buf, sizeof buf, &got, 0) && got > 0) {
            write_all(out, buf, got);
        }
        CloseHandle(h);
    }
    ExitProcess(failed);
    return 0xFFFF;
}
