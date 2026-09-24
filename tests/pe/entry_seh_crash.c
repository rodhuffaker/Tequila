/* An exception nothing handles ends the process, with the exception's code
 * as its exit code (here 0x42 in the low byte, which is all a Linux exit
 * status keeps). */
#include <windows.h>

unsigned entry(void) {
    RaiseException(0xE0000042, 0, 0, 0);
    return 0; /* not reached */
}
