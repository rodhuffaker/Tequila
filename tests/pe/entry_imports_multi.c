/* Imports from three DLLs, several functions each, so the import parser and
 * IAT layout are checked against something with real structure. Never run:
 * the imports are only referenced so the linker keeps them. */
__declspec(dllimport) void __stdcall ExitProcess(unsigned code);
__declspec(dllimport) unsigned __stdcall GetCurrentProcessId(void);
__declspec(dllimport) unsigned __stdcall GetTickCount(void);
__declspec(dllimport) int __stdcall MessageBoxA(void *hwnd, const char *text, const char *caption, unsigned type);
__declspec(dllimport) int __stdcall GetUserNameA(char *buffer, unsigned long *size);
__declspec(dllimport) unsigned __stdcall GetVersion(void);

unsigned entry(void) {
    char name[32];
    unsigned long size = sizeof name;
    GetUserNameA(name, &size);
    MessageBoxA(0, name, "tequila", GetTickCount());
    ExitProcess(GetCurrentProcessId() + GetVersion());
    return 0;
}
