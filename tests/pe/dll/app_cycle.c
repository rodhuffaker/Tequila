/* Imports libcyca, which is in a cycle with libcycb. */
__declspec(dllimport) unsigned cyca_fn(void);

unsigned entry(void) { return cyca_fn() + 2; }
