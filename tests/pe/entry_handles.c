/*
 * Exercises the handle model through kernel32 (events, DuplicateHandle,
 * pseudo-handles, handle attributes, named-object lifetime) and exits with a
 * bitmask of the checks that FAILED (0 = all passed). The comments say what
 * each check is about; docs/BEHAVIOR_LEDGER.md says how well each is known.
 */
#include <stdint.h>

typedef void *HANDLE;
typedef unsigned DWORD;
typedef int BOOL;
typedef const unsigned short *LPCWSTR;

__declspec(dllimport) HANDLE __stdcall CreateEventW(void *attrs, BOOL manual, BOOL initial, LPCWSTR name);
__declspec(dllimport) HANDLE __stdcall OpenEventW(DWORD access, BOOL inherit, LPCWSTR name);
__declspec(dllimport) BOOL __stdcall SetEvent(HANDLE h);
__declspec(dllimport) BOOL __stdcall ResetEvent(HANDLE h);
__declspec(dllimport) BOOL __stdcall CloseHandle(HANDLE h);
__declspec(dllimport) BOOL __stdcall DuplicateHandle(HANDLE srcProc, HANDLE src, HANDLE dstProc, HANDLE *dst,
                                                     DWORD access, BOOL inherit, DWORD options);
__declspec(dllimport) BOOL __stdcall GetHandleInformation(HANDLE h, DWORD *flags);
__declspec(dllimport) BOOL __stdcall SetHandleInformation(HANDLE h, DWORD mask, DWORD flags);
__declspec(dllimport) HANDLE __stdcall GetCurrentProcess(void);
__declspec(dllimport) HANDLE __stdcall GetCurrentThread(void);
__declspec(dllimport) DWORD __stdcall GetCurrentProcessId(void);
__declspec(dllimport) DWORD __stdcall GetCurrentThreadId(void);
__declspec(dllimport) DWORD __stdcall GetLastError(void);
__declspec(dllimport) void __stdcall SetLastError(DWORD code);
__declspec(dllimport) void __stdcall ExitProcess(DWORD code);

#define DUPLICATE_CLOSE_SOURCE 1
#define DUPLICATE_SAME_ACCESS 2
#define EVENT_MODIFY_STATE 2
#define SYNCHRONIZE 0x100000
#define HANDLE_FLAG_INHERIT 1
#define HANDLE_FLAG_PROTECT_FROM_CLOSE 2

static DWORD failed = 0;
static void check(int ok, int bit) { if (!ok) failed |= 1u << bit; }
static int last_is(DWORD code) { return GetLastError() == code; }

static const unsigned short NAME[] = { 't', 'q', '_', 'e', 'v', 't', 0 };
static const unsigned short NAME_UPPER[] = { 'T', 'Q', '_', 'E', 'V', 'T', 0 };
static const unsigned short MISSING[] = { 'n', 'o', 'p', 'e', 0 };

unsigned entry(void) {
    HANDLE cp = GetCurrentProcess();

    /* 0: an unnamed event: a nonzero handle, a multiple of four, not a pseudo-handle. */
    HANDLE h = CreateEventW(0, 1, 0, 0);
    check(h != 0 && ((uintptr_t)h & 3) == 0 && h != (HANDLE)-1 && h != (HANDLE)-2, 0);
    /* 1: it can be signaled and reset. */
    check(SetEvent(h) && ResetEvent(h), 1);
    /* 2: closing works once; the stale handle is then invalid. */
    check(CloseHandle(h), 2);
    SetLastError(0);
    check(!CloseHandle(h) && last_is(6), 3);
    SetLastError(0);
    check(!SetEvent(h) && last_is(6), 4);
    /* 5: NULL and arbitrary values are invalid handles. */
    SetLastError(0);
    check(!CloseHandle(0) && last_is(6), 5);
    SetLastError(0);
    check(!CloseHandle((HANDLE)0x7FFF0) && last_is(6), 6);

    /* 7: pseudo-handles are distinguishable. */
    check(cp == (HANDLE)-1 && GetCurrentThread() == (HANDLE)-2, 7);
    /* 8: a pseudo-handle duplicates into a real one. */
    HANDLE real = 0;
    check(DuplicateHandle(cp, cp, cp, &real, 0, 0, DUPLICATE_SAME_ACCESS)
              && real != 0 && real != (HANDLE)-1 && ((uintptr_t)real & 3) == 0 && CloseHandle(real), 8);

    /* 9: two handles, one object; closing one leaves the other working. */
    h = CreateEventW(0, 1, 0, 0);
    HANDLE d = 0;
    check(DuplicateHandle(cp, h, cp, &d, 0, 0, DUPLICATE_SAME_ACCESS) && d != 0 && d != h, 9);
    check(CloseHandle(h) && SetEvent(d), 10);
    check(CloseHandle(d), 11);
    SetLastError(0);
    check(!SetEvent(d) && last_is(6), 12);

    /* 13: access belongs to the handle, not the object. */
    h = CreateEventW(0, 1, 0, 0);
    d = 0;
    check(DuplicateHandle(cp, h, cp, &d, SYNCHRONIZE, 0, 0), 13);
    SetLastError(0);
    check(!SetEvent(d) && last_is(5) && SetEvent(h), 14);
    CloseHandle(d);
    CloseHandle(h);

    /* 15-18: handle attributes belong to the handle. */
    h = CreateEventW(0, 1, 0, 0);
    d = 0;
    DuplicateHandle(cp, h, cp, &d, 0, 0, DUPLICATE_SAME_ACCESS);
    DWORD flags = 0xFF;
    check(GetHandleInformation(h, &flags) && flags == 0, 15);
    check(SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)
              && GetHandleInformation(h, &flags) && flags == HANDLE_FLAG_INHERIT, 16);
    check(GetHandleInformation(d, &flags) && flags == 0, 17);
    check(SetHandleInformation(h, HANDLE_FLAG_PROTECT_FROM_CLOSE, HANDLE_FLAG_PROTECT_FROM_CLOSE)
              && !CloseHandle(h) && SetEvent(h), 18);
    SetHandleInformation(h, HANDLE_FLAG_PROTECT_FROM_CLOSE, 0);
    CloseHandle(h);
    CloseHandle(d);

    /* 19-22: named events: sharing, case sensitivity, and lifetime. */
    SetLastError(99);
    HANDLE a = CreateEventW(0, 1, 0, NAME);
    check(a != 0 && last_is(0), 19);
    HANDLE b = CreateEventW(0, 1, 0, NAME);
    check(b != 0 && b != a && last_is(183), 20);
    HANDLE c = CreateEventW(0, 1, 0, NAME_UPPER);
    check(c != 0 && last_is(0), 21);
    HANDLE o = OpenEventW(EVENT_MODIFY_STATE, 0, NAME);
    check(o != 0, 22);
    SetLastError(0);
    check(OpenEventW(EVENT_MODIFY_STATE, 0, MISSING) == 0 && last_is(2), 23);
    CloseHandle(a);
    HANDLE still = OpenEventW(EVENT_MODIFY_STATE, 0, NAME);
    check(still != 0, 24); /* b and o still hold it */
    CloseHandle(still);
    CloseHandle(b);
    CloseHandle(o);
    SetLastError(0);
    check(OpenEventW(EVENT_MODIFY_STATE, 0, NAME) == 0 && last_is(2), 25); /* the name is free again */
    CloseHandle(c);

    /* 26-28: DuplicateHandle argument rules. */
    h = CreateEventW(0, 1, 0, 0);
    SetLastError(0);
    check(!DuplicateHandle(cp, h, cp, 0, 0, 0, DUPLICATE_SAME_ACCESS) && last_is(87), 26);
    SetLastError(0);
    check(!DuplicateHandle(cp, h, cp, (HANDLE *)8, 0, 0, DUPLICATE_SAME_ACCESS) && last_is(998) && SetEvent(h), 27);
    SetLastError(0);
    check(!DuplicateHandle((HANDLE)0x1234, h, cp, &d, 0, 0, DUPLICATE_SAME_ACCESS) && last_is(6), 28);
    check(DuplicateHandle(cp, h, cp, 0, 0, 0, DUPLICATE_CLOSE_SOURCE), 29);
    SetLastError(0);
    check(!CloseHandle(h) && last_is(6), 30); /* the source was closed */

    /* 31: the process and thread report distinct nonzero ids. */
    check(GetCurrentProcessId() != 0 && GetCurrentThreadId() != 0 && GetCurrentProcessId() != GetCurrentThreadId(), 31);

    ExitProcess(failed);
    return 0xFFFF;
}
