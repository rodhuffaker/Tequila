/* Explicit PE TLS template, avoiding MinGW's emulated compiler TLS. */
#include <windows.h>
__attribute__((section(".tls$AAA"))) char tls_start[1];
__attribute__((section(".tls$BBB"))) int tls_value = 5;
__attribute__((section(".tls$ZZZ"))) char tls_end[1];
DWORD _tls_index = 0xFFFFFFFFu;
static char *tls_block(void) {
    ULONG_PTR array;
    __asm__ volatile("movq %%gs:0x58, %0" : "=r"(array));
    return ((char **)array)[_tls_index];
}
#define TLS_VALUE (*(int *)(tls_block() + ((char *)&tls_value - tls_start)))
typedef struct { ULONG_PTR start, end, index, callbacks; DWORD zero_fill, characteristics; } TLS_DIRECTORY;
const TLS_DIRECTORY _tls_used = {
    (ULONG_PTR)tls_start, (ULONG_PTR)tls_end, (ULONG_PTR)&_tls_index,
    (ULONG_PTR)tls_callbacks, 16, 0
};
