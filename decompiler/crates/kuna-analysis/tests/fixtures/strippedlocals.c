/* strippedlocals fixture: a variable only debug information names.
 *
 * `ld -x` drops local symbols and keeps the DWARF, so no symbol table names
 * `counter` or `total`, and the linker's own untyped `__bss_start` and
 * `_edata`, which it keeps, sit on the first byte of one of them. */
static int counter, total;

void _start(void)
{
    counter++;
    total += counter;
    for (;;)
        ;
}
