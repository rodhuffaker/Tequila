/* No imports after the marker: timeout must not rely on guest cooperation. */
#include <windows.h>
void entry(void) {
    SetLastError(123);
    for (;;) { }
}
