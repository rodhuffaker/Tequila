/*
 * Entry point whose result depends on absolute addresses stored in the
 * image (pointers in .data, a function pointer), so it is only correct if
 * base relocations were applied when the image was mapped away from its
 * preferred ImageBase. `volatile` keeps the compiler from folding the
 * indirections away.
 */
static int values[3] = { 10, 20, 30 };
static int *volatile pointers[3] = { &values[0], &values[1], &values[2] };

static int twice(int x) { return x * 2; }
static int (*volatile op)(int) = twice;

unsigned entry(void) {
    return (unsigned)(*pointers[0] + *pointers[1] + *pointers[2] + op(1));
}
