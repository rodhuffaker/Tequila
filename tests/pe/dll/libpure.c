/* A DLL that imports nothing: usable with only Tequila's built-in behaviors.
 * It remembers the lpvReserved it was attached with, which Microsoft
 * documents as non-NULL for a DLL loaded through an import table. */
static void *attach_reserved = 0;

__declspec(dllexport) unsigned pure_add(unsigned a, unsigned b) { return a + b; }
__declspec(dllexport) unsigned pure_attached_statically(void) { return attach_reserved != 0; }

int __stdcall DllMain(void *instance, unsigned reason, void *reserved) {
    (void)instance;
    if (reason == 1) attach_reserved = reserved;
    return 1;
}
