/* An interpreter whose mask is wider than its table of labels, with the dynamic section right
 * behind the table: the tags there are small numbers, which are no labels.
 * Build: clang --target=x86_64-linux-gnu -O2 -fPIC -fno-asynchronous-unwind-tables -c label_table_tail.c -o t.o
 *        ld.lld -shared --hash-style=gnu -o label_table_tail_x86_64.so t.o */
long run(const unsigned char *code, long value) {
    static const void *const labels[] = {&&add, &&twice, &&negate, &&less, &&stop};
#define NEXT goto *labels[*code++ & 15]
    NEXT;
add:
    value += *code++;
    NEXT;
twice:
    value *= 2;
    NEXT;
negate:
    value = -value;
    NEXT;
less:
    value -= 3;
    NEXT;
stop:
    return value;
}
