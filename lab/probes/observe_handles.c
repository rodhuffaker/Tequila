/*
 * Observes handle semantics: what values handles take, how they are reused,
 * what closing and duplicating do in the corner cases, and how named events
 * behave. Every line here corresponds to something docs/BEHAVIOR_LEDGER.md
 * marks INFERRED or open.
 */
#include "observe.h"

__declspec(dllimport) HANDLE __stdcall CreateEventW(void *attrs, BOOL manual, BOOL initial, LPCWSTR name);
__declspec(dllimport) HANDLE __stdcall OpenEventW(DWORD access, BOOL inherit, LPCWSTR name);
__declspec(dllimport) BOOL __stdcall SetEvent(HANDLE h);
__declspec(dllimport) BOOL __stdcall CloseHandle(HANDLE h);
__declspec(dllimport) BOOL __stdcall DuplicateHandle(HANDLE sp, HANDLE s, HANDLE tp, HANDLE *t, DWORD access, BOOL inherit, DWORD options);
__declspec(dllimport) BOOL __stdcall GetHandleInformation(HANDLE h, DWORD *flags);
__declspec(dllimport) BOOL __stdcall SetHandleInformation(HANDLE h, DWORD mask, DWORD flags);
__declspec(dllimport) HANDLE __stdcall GetCurrentProcess(void);
__declspec(dllimport) HANDLE __stdcall GetCurrentThread(void);
__declspec(dllimport) DWORD __stdcall GetCurrentProcessId(void);
__declspec(dllimport) DWORD __stdcall GetCurrentThreadId(void);

static const unsigned short NAME[] = { 'o', 'b', 's', '_', 'n', 0 };
static const unsigned short NAME_LOWER[] = { 'o', 'b', 's', '_', 'l', 0 };
static const unsigned short NAME_UPPER[] = { 'O', 'B', 'S', '_', 'L', 0 };
static const unsigned short EMPTY[] = { 0 };
static unsigned short LONG_NAME[301];

#define SYNCHRONIZE 0x100000
#define EVENT_ALL_ACCESS 0x1F0003

unsigned entry(void) {
    HANDLE cp = GetCurrentProcess();

    /* ---- what handle values look like, and how they are reused ---- */
    HANDLE first = CreateEventW(0, 1, 0, 0);
    HANDLE second = CreateEventW(0, 1, 0, 0);
    emit("handle.first.low_bits", (uint64_t)first & 3);
    emit("handle.first.nonzero", first != 0);
    emit("handle.second_minus_first", (uint64_t)second - (uint64_t)first);
    CloseHandle(first);
    HANDLE third = CreateEventW(0, 1, 0, 0);
    emit("handle.reuse.third_equals_first", third == first);
    HANDLE a = CreateEventW(0, 1, 0, 0), b = CreateEventW(0, 1, 0, 0), c = CreateEventW(0, 1, 0, 0);
    CloseHandle(a); CloseHandle(c); CloseHandle(b);
    HANDLE x = CreateEventW(0, 1, 0, 0), y = CreateEventW(0, 1, 0, 0), z = CreateEventW(0, 1, 0, 0);
    emit("handle.reuse.x_is_last_closed", x == b);
    emit("handle.reuse.y_is_second_last", y == c);
    emit("handle.reuse.z_is_first_closed", z == a);
    CloseHandle(x); CloseHandle(y); CloseHandle(z); CloseHandle(second); CloseHandle(third);

    /* ---- pseudo-handles ---- */
    emit("pseudo.process", (uint64_t)cp);
    emit("pseudo.thread", (uint64_t)GetCurrentThread());
    OBSERVE("close.pseudo_process", CloseHandle(cp));
    OBSERVE("close.pseudo_thread", CloseHandle(GetCurrentThread()));
    OBSERVE("close.invalid_handle_value", CloseHandle((HANDLE)(uintptr_t)-1));
    OBSERVE("getinfo.pseudo_process", GetHandleInformation(cp, &(DWORD){0}));
    OBSERVE("setevent.pseudo_process", SetEvent(cp));
    HANDLE real = 0;
    OBSERVE("dup.pseudo_process", DuplicateHandle(cp, cp, cp, &real, 0, 0, 2));
    emit("dup.pseudo_process.low_bits", (uint64_t)real & 3);
    emit("dup.pseudo_process.is_pseudo", real == cp);
    CloseHandle(real);

    /* ---- invalid handles ---- */
    OBSERVE("close.null", CloseHandle(0));
    OBSERVE("close.small_unopened", CloseHandle((HANDLE)0x7FFF0));
    HANDLE h = CreateEventW(0, 1, 0, 0);
    CloseHandle(h);
    OBSERVE("close.stale", CloseHandle(h));
    OBSERVE("setevent.stale", SetEvent(h));

    /* ---- attributes ---- */
    h = CreateEventW(0, 1, 0, 0);
    DWORD flags = 0xFF;
    OBSERVE("getinfo.initial", GetHandleInformation(h, &flags));
    emit("getinfo.initial.flags", flags);
    OBSERVE("setinfo.unknown_mask_bit", SetHandleInformation(h, 4, 4));
    OBSERVE("setinfo.protect", SetHandleInformation(h, 2, 2));
    OBSERVE("close.protected", CloseHandle(h));
    OBSERVE("setevent.after_failed_protected_close", SetEvent(h));
    SetHandleInformation(h, 2, 0);
    CloseHandle(h);

    /* ---- duplication corner cases ---- */
    h = CreateEventW(0, 1, 0, 0);
    HANDLE d = 0;
    OBSERVE("dup.null_target", DuplicateHandle(cp, h, cp, 0, 0, 0, 2));
    OBSERVE("dup.bad_target_pointer", DuplicateHandle(cp, h, cp, (HANDLE *)8, 0, 0, 2));
    OBSERVE("dup.other_process_bogus", DuplicateHandle((HANDLE)0x1234, h, cp, &d, 0, 0, 2));
    /* Asking for more access than the source has. */
    HANDLE narrow = 0, wide = 0;
    DuplicateHandle(cp, h, cp, &narrow, SYNCHRONIZE, 0, 0);
    OBSERVE("dup.more_access_than_source", DuplicateHandle(cp, narrow, cp, &wide, EVENT_ALL_ACCESS, 0, 0));
    OBSERVE("setevent.narrow_handle", SetEvent(narrow));
    OBSERVE("dup.close_source_null_target", DuplicateHandle(cp, h, cp, 0, 0, 0, 1));
    OBSERVE("close.after_close_source", CloseHandle(h));
    CloseHandle(narrow);
    if (wide) CloseHandle(wide);

    /* ---- named events ---- */
    SetLastError(0xDEAD);
    HANDLE n1 = CreateEventW(0, 1, 0, NAME);
    emit("named.first_create.error", GetLastError());
    HANDLE n2 = CreateEventW(0, 1, 0, NAME);
    emit("named.second_create.error", GetLastError());
    emit("named.second_create.distinct_handle", n2 != n1);
    SetLastError(0xDEAD);
    HANDLE unnamed = CreateEventW(0, 1, 0, 0);
    emit("unnamed.create.error", GetLastError());
    CloseHandle(unnamed);
    HANDLE l1 = CreateEventW(0, 1, 0, NAME_LOWER);
    HANDLE l2 = CreateEventW(0, 1, 0, NAME_UPPER);
    emit("named.case.second_create.error", GetLastError());
    HANDLE e1 = CreateEventW(0, 1, 0, EMPTY);
    HANDLE e2 = CreateEventW(0, 1, 0, EMPTY);
    emit("named.empty.second_create.error", GetLastError());
    for (int i = 0; i < 300; i++) LONG_NAME[i] = 'L';
    SetLastError(0xDEAD);
    HANDLE big = CreateEventW(0, 1, 0, LONG_NAME);
    emit("named.300_chars.result_nonzero", big != 0);
    emit("named.300_chars.error", GetLastError());
    CloseHandle(n1);
    HANDLE still = OpenEventW(2, 0, NAME);
    emit("named.open_while_other_handle_open", still != 0);
    CloseHandle(n2); CloseHandle(still);
    OBSERVE("named.open_after_all_closed", OpenEventW(2, 0, NAME));
    OBSERVE("named.open_null_name", OpenEventW(2, 0, 0));
    CloseHandle(l1); CloseHandle(l2); CloseHandle(e1); CloseHandle(e2); if (big) CloseHandle(big);

    /* ---- identity ---- */
    emit("process_id.nonzero", GetCurrentProcessId() != 0);
    emit("process_id.multiple_of_4", (GetCurrentProcessId() & 3) == 0);
    emit("thread_id.nonzero", GetCurrentThreadId() != 0);
    emit("process_id.differs_from_thread_id", GetCurrentProcessId() != GetCurrentThreadId());

    ExitProcess(0);
    return 0;
}
