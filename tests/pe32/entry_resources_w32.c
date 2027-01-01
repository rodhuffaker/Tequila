/* PE32 (32-bit) fixture for tequila-loader32's FindResourceW binding -
 * the real FindResourceA counterpart entry_resources32.c already covers,
 * but called with real UTF-16LE (wide) name/type arguments instead of
 * ASCII ones, against the very same kind of real `.rsrc` section
 * (entry_resources_w32.rc, embedded by i686-w64-mingw32-windres): one
 * RT_RCDATA resource found by its own numeric name (101), one found by
 * a real wide string name (L"MYNAMED", also looked up once in a
 * different case - real Windows resource name matching is
 * case-insensitive for FindResourceW too, not only FindResourceA),
 * plus one lookup that must come back NULL because no resource with
 * that id exists at all. Returns one of several distinct 0xDEAD000N
 * sentinels naming exactly which step failed, or 0x600DF00D if every
 * step succeeded. */

typedef unsigned short wchar_t_;

#define MAKEINTRESOURCEW(id) ((const wchar_t_ *)(unsigned long)(unsigned short)(id))
#define RT_RCDATA MAKEINTRESOURCEW(10)

__declspec(dllimport) void *__stdcall FindResourceW(void *, const wchar_t_ *, const wchar_t_ *);
__declspec(dllimport) void *__stdcall LoadResource(void *, void *);
__declspec(dllimport) unsigned long __stdcall SizeofResource(void *, void *);
__declspec(dllimport) void *__stdcall LockResource(void *);

static const wchar_t_ w_mynamed[] = {'M', 'Y', 'N', 'A', 'M', 'E', 'D', 0};
static const wchar_t_ w_mynamed_lower[] = {'m', 'y', 'n', 'a', 'm', 'e', 'd', 0};

static int bytes_match(const char *got, const char *want, unsigned long len) {
    for (unsigned long i = 0; i < len; i++) {
        if (got[i] != want[i]) {
            return 0;
        }
    }
    return 1;
}

unsigned entry(void) {
    void *by_id = FindResourceW(0, MAKEINTRESOURCEW(101), RT_RCDATA);
    if (!by_id) {
        return 0xDEAD0001;
    }
    unsigned long size_by_id = SizeofResource(0, by_id);
    static const char expect_by_id[] = "Payload by numeric id and type";
    if (size_by_id != sizeof(expect_by_id) - 1) {
        return 0xDEAD0002;
    }
    void *loaded_by_id = LoadResource(0, by_id);
    if (!loaded_by_id) {
        return 0xDEAD0003;
    }
    void *locked_by_id = LockResource(loaded_by_id);
    if (locked_by_id != loaded_by_id) {
        return 0xDEAD0004; /* LockResource must be the identity function. */
    }
    if (!bytes_match((const char *)locked_by_id, expect_by_id, size_by_id)) {
        return 0xDEAD0005;
    }

    void *by_name = FindResourceW(0, w_mynamed, RT_RCDATA);
    if (!by_name) {
        return 0xDEAD0006;
    }
    /* Same lookup, different case - proves the match is really
     * case-insensitive for FindResourceW too. */
    if (!FindResourceW(0, w_mynamed_lower, RT_RCDATA)) {
        return 0xDEAD0007;
    }
    unsigned long size_by_name = SizeofResource(0, by_name);
    static const char expect_by_name[] = "Payload by string name";
    if (size_by_name != sizeof(expect_by_name) - 1) {
        return 0xDEAD0008;
    }
    void *locked_by_name = LockResource(LoadResource(0, by_name));
    if (!bytes_match((const char *)locked_by_name, expect_by_name, size_by_name)) {
        return 0xDEAD0009;
    }

    if (FindResourceW(0, MAKEINTRESOURCEW(999), RT_RCDATA)) {
        return 0xDEAD000A; /* no such resource - must come back NULL. */
    }

    return 0x600DF00D;
}
