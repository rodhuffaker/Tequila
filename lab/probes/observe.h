/*
 * Shared plumbing for observation probes.
 *
 * A probe *observes*: it performs an operation and reports what happened,
 * one `key=value` line per fact, without deciding what is right. The same
 * executable runs on real Windows and on Tequila, and the two outputs are
 * compared line by line; a line that differs is a behavioral difference,
 * and a line only Windows has run is evidence for a ledger entry
 * (docs/BEHAVIOR_LEDGER.md).
 *
 * Values are 64-bit and printed in hex. A handle prints as its value, a
 * BOOL as 0 or 1, a last-error as its code. Where a value is legitimately
 * run-specific (an address), the probe prints only a property of it (its
 * alignment, whether it is nonzero), never the raw number.
 *
 * No C runtime: output goes through GetStdHandle + WriteFile.
 */
#include <stdint.h>

typedef void *HANDLE;
typedef unsigned DWORD;
typedef int BOOL;
typedef uint64_t SIZE_T;
typedef const unsigned short *LPCWSTR;

__declspec(dllimport) HANDLE __stdcall GetStdHandle(DWORD id);
__declspec(dllimport) BOOL __stdcall WriteFile(HANDLE h, const void *buf, DWORD n, DWORD *written, void *overlapped);
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);

static void emit_raw(const char *s) {
    unsigned n = 0;
    while (s[n]) n++;
    DWORD written = 0;
    WriteFile(GetStdHandle((DWORD)-11), s, n, &written, 0);
}

static void emit_hex(uint64_t v) {
    char buf[19];
    int i = 18;
    buf[i] = 0;
    do {
        buf[--i] = "0123456789abcdef"[v & 15];
        v >>= 4;
    } while (v);
    buf[--i] = 'x';
    buf[--i] = '0';
    emit_raw(buf + i);
}

/* key=0xvalue */
static void emit(const char *key, uint64_t value) {
    emit_raw(key);
    emit_raw("=");
    emit_hex(value);
    emit_raw("\n");
}

/* key=0xresult key.error=0xGetLastError, with the error cleared first by
 * the caller so a stale value is never reported as the operation's. */
static void emit_result(const char *key, uint64_t result) {
    DWORD error = GetLastError();
    emit(key, result);
    char name[96];
    unsigned n = 0;
    while (key[n] && n < 80) { name[n] = key[n]; n++; }
    const char suffix[] = ".error";
    for (unsigned i = 0; suffix[i]; i++) name[n++] = suffix[i];
    name[n] = 0;
    emit(name, error);
}

#define OBSERVE(key, expr) do { SetLastError(0xDEAD); emit_result(key, (uint64_t)(expr)); } while (0)
