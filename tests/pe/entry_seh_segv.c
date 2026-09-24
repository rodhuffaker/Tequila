/* A write to memory that is not there, with no handler: the process ends
 * with STATUS_ACCESS_VIOLATION, whose low byte (all a Linux exit status
 * keeps) is 5, and says what happened. */
unsigned entry(void) {
    *(volatile int *)0x10 = 5;
    return 0; /* not reached */
}
