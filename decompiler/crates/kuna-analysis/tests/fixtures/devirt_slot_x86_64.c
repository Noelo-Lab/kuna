/* devirt_slot_x86_64: a Tigress-style in-function interpreter (the
   instruction set of devirt_frame_x86_64.c, with an AND and a byte read)
   whose program computes a value from two frame slots and then reads one of
   them through a computed offset.

   tg_reuse   the AND of st[0] and st[1], then an indexed read of either:

                  st[0..3] = a, a * 3, a + 2, a + 3;
                  i = a & 1;
                  *(long *)((char *)&st[0] + i * 8) = a + 5;
                  st[3] = st[0] & st[1];
                  x = *(long *)((char *)&st[0] + i * 8);
                  return x + st[3] + *((char *)&st[3] + 1);

   The indexed write keeps st[0] and st[1] from being replaced by the values
   stored to them, and the byte read of st[3] splits the store of the AND, so
   its result is a value of its own with more than one reader.

   `./devirt_slot_x86_64 A...` prints the result for a = argc (13 for a = 2,
   16 for a = 7).

   Build (gcc 11, Ubuntu 22.04 defaults):
       gcc -O0 -o devirt_slot_x86_64 devirt_slot_x86_64.c */
#include <stdio.h>

enum { T_ARG = 1, T_CONST, T_LOCAL, T_LOAD, T_LOADB, T_STORE, T_ADD, T_MUL, T_AND, T_INDEX, T_RET };

/* st[0..3] at locals + 16..47, i at locals + 8, x at locals + 0. */
#define INDEXED T_LOCAL, 16, T_LOCAL, 8, T_LOAD, T_CONST, 8, 0, 0, 0, T_MUL, T_INDEX

unsigned char sr_code[] = {
    T_ARG, T_LOCAL, 16, T_STORE,
    T_ARG, T_CONST, 3, 0, 0, 0, T_MUL, T_LOCAL, 24, T_STORE,
    T_ARG, T_CONST, 2, 0, 0, 0, T_ADD, T_LOCAL, 32, T_STORE,
    T_ARG, T_CONST, 3, 0, 0, 0, T_ADD, T_LOCAL, 40, T_STORE,
    T_ARG, T_CONST, 1, 0, 0, 0, T_AND, T_LOCAL, 8, T_STORE,
    T_ARG, T_CONST, 5, 0, 0, 0, T_ADD, INDEXED, T_STORE,
    T_LOCAL, 16, T_LOAD, T_LOCAL, 24, T_LOAD, T_AND, T_LOCAL, 40, T_STORE,
    INDEXED, T_LOAD, T_LOCAL, 0, T_STORE,
    T_LOCAL, 0, T_LOAD, T_LOCAL, 40, T_LOAD, T_ADD, T_LOCAL, 41, T_LOADB, T_ADD, T_RET,
};

union tg_node { long l; void *p; };

#define INTERPRETER(code)                                                                      \
    char locals[64];                                                                           \
    union tg_node stack[16], *sp = stack;                                                      \
    unsigned char *pc = code;                                                                  \
    for (;;)                                                                                   \
        switch (*pc) {                                                                         \
        case T_ARG: (sp + 1)->l = a; sp++; pc += 1; break;                                     \
        case T_CONST: (sp + 1)->l = *(int *)(pc + 1); sp++; pc += 5; break;                    \
        case T_LOCAL: (sp + 1)->p = locals + pc[1]; sp++; pc += 2; break;                      \
        case T_LOAD: sp->l = *(long *)sp->p; pc += 1; break;                                   \
        case T_LOADB: sp->l = *(char *)sp->p; pc += 1; break;                                  \
        case T_STORE: *(long *)sp->p = (sp - 1)->l; sp -= 2; pc += 1; break;                   \
        case T_ADD: (sp - 1)->l = (sp - 1)->l + sp->l; sp--; pc += 1; break;                   \
        case T_MUL: (sp - 1)->l = (sp - 1)->l * sp->l; sp--; pc += 1; break;                   \
        case T_AND: (sp - 1)->l = (sp - 1)->l & sp->l; sp--; pc += 1; break;                   \
        case T_INDEX: (sp - 1)->p = (char *)(sp - 1)->p + sp->l; sp--; pc += 1; break;         \
        case T_RET: return sp->l;                                                              \
        }

long tg_reuse(long a) { INTERPRETER(sr_code) }

int main(int argc, char **argv)
{
    long a = argc;
    printf("%ld\n", tg_reuse(a));
    return 0;
}
