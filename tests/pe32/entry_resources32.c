/* PE32 (32-bit) fixture for tequila-loader32's FindResourceA/
 * LoadResource/SizeofResource/LockResource, against a real `.rsrc`
 * section (entry_resources32.rc, embedded by i686-w64-mingw32-windres)
 * rather than a hand-built one: one RT_RCDATA resource found by its own
 * numeric name (101), one found by a real string name ("MYNAMED", also
 * looked up once in a different case - real Windows resource name
 * matching is case-insensitive, not a shortcut taken here), plus one
 * lookup that must come back NULL because no resource with that id
 * exists at all. Returns one of several distinct 0xDEAD000N sentinels
 * naming exactly which step failed, or 0x600DF00D if every step
 * succeeded. */

#define MAKEINTRESOURCEA(id) ((const char *)(unsigned long)(unsigned short)(id))
#define RT_RCDATA MAKEINTRESOURCEA(10)

__declspec(dllimport) void *__stdcall FindResourceA(void *, const char *, const char *);
__declspec(dllimport) void *__stdcall LoadResource(void *, void *);
__declspec(dllimport) unsigned long __stdcall SizeofResource(void *, void *);
__declspec(dllimport) void *__stdcall LockResource(void *);

static int bytes_match(const char *got, const char *want, unsigned long len) {
    for (unsigned long i = 0; i < len; i++) {
        if (got[i] != want[i]) {
            return 0;
        }
    }
    return 1;
}

unsigned entry(void) {
    void *by_id = FindResourceA(0, MAKEINTRESOURCEA(101), RT_RCDATA);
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

    void *by_name = FindResourceA(0, "MYNAMED", RT_RCDATA);
    if (!by_name) {
        return 0xDEAD0006;
    }
    /* Same lookup, different case - proves the match is really
     * case-insensitive, not an accident of exact-string luck above. */
    if (!FindResourceA(0, "mynamed", RT_RCDATA)) {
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

    if (FindResourceA(0, MAKEINTRESOURCEA(999), RT_RCDATA)) {
        return 0xDEAD000A; /* no such resource - must come back NULL. */
    }

    return 0x600DF00D;
}
