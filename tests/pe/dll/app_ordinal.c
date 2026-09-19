/* Imports libbase's base_add by ordinal (2), via an import library that
 * carries no names. */
__declspec(dllimport) unsigned base_add(unsigned a, unsigned b);

unsigned entry(void) { return base_add(40, 2); }
