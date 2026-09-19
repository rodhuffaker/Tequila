/* Imports only libmid, so libbase is reached purely as libmid's dependency:
 * discovery order (libmid first) and initialization order (libbase first)
 * differ. */
__declspec(dllimport) unsigned mid_compute(unsigned x);

unsigned entry(void) { return mid_compute(1); }
