/* Loaded only through LoadLibraryA at run time: nothing's import table names
 * it (TQ68). DllMain records whether lpvReserved was NULL, which Windows
 * documents as true for a dynamic load and false for a static one. */
static int attached_dynamically = 0;

__declspec(dllexport) unsigned plug_add(unsigned a, unsigned b) { return a + b; }
__declspec(dllexport) int plug_attached_dynamically(void) { return attached_dynamically; }

int __stdcall DllMain(void *instance, unsigned reason, void *reserved) {
    (void)instance;
    if (reason == 1) attached_dynamically = (reserved == 0);
    return 1;
}
