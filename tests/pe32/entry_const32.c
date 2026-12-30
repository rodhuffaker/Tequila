/* PE32 (32-bit) counterpart of tests/pe/entry_const.c, for tequila-pe's
 * PE32 parser (tequila-abi32's loader groundwork): the smallest useful
 * 32-bit PE, entry point returns a known value. */
unsigned entry(void) {
    return 0xC0DEC0DEu;
}
