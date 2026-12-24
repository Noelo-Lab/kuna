# gnu_unique fixture: one STB_GNU_UNIQUE data object beside a plain global one,
# assembled into a relocatable object and linked into a shared object.
    .data
    .globl uniq_counter
    .type uniq_counter, @gnu_unique_object
    .size uniq_counter, 4
uniq_counter:
    .long 7
    .globl plain_counter
    .type plain_counter, @object
    .size plain_counter, 4
plain_counter:
    .long 9
