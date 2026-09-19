/* Imports from libbad, whose DllMain fails. */
__declspec(dllimport) unsigned bad_fn(void);

unsigned entry(void) { return bad_fn(); }
