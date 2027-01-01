/*
 * MultiByteToWideChar's real CP_UTF8 path must decode genuine multi-byte
 * UTF-8, not treat each byte as Latin-1 (which every other code page this
 * runtime supports is approximated as). "caf\xC3\xA9" is "café" in real
 * UTF-8 - two bytes collapsing to the single code unit U+00E9, not two
 * separate code units.
 */
#include <windows.h>
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)

int entry(void) {
    const char utf8[] = { 'c', 'a', 'f', (char)0xC3, (char)0xA9, 0 };

    WCHAR nul_terminated[16] = {0};
    int written = MultiByteToWideChar(CP_UTF8, 0, utf8, -1, nul_terminated, 16);
    CHECK(written == 5);
    CHECK(nul_terminated[0] == L'c' && nul_terminated[1] == L'a' && nul_terminated[2] == L'f');
    CHECK(nul_terminated[3] == 0x00E9);
    CHECK(nul_terminated[4] == 0);

    WCHAR explicit_len[16] = {0};
    int written2 = MultiByteToWideChar(CP_UTF8, 0, utf8, 5, explicit_len, 16);
    CHECK(written2 == 4);
    CHECK(explicit_len[3] == 0x00E9);

    return 42;
}
