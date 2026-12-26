enum { V_A = 1, V_B, V_CONST, V_LOCAL, V_LOAD, V_STORE, V_ADD, V_MUL, V_AND, V_XOR, V_LT, V_BRF, V_GOTO, V_RET };

unsigned char respelled_sum[] = { V_A, V_B, V_XOR, V_A, V_B, V_AND, V_CONST, 2, V_MUL, V_ADD, V_RET };

unsigned char plain_sum[] = { V_A, V_B, V_ADD, V_CONST, 5, V_ADD, V_RET };

unsigned char respelled_loop[] = {
    V_CONST, 0, V_LOCAL, 0, V_STORE,
    V_CONST, 0, V_LOCAL, 8, V_STORE,
    V_LOCAL, 8, V_LOAD, V_B, V_LT, V_BRF, 28,
    V_LOCAL, 0, V_LOAD, V_A, V_XOR,
    V_LOCAL, 0, V_LOAD, V_A, V_AND, V_CONST, 2, V_MUL, V_ADD, V_LOCAL, 0, V_STORE,
    V_LOCAL, 8, V_LOAD, V_CONST, 1, V_ADD, V_LOCAL, 8, V_STORE,
    V_GOTO, (unsigned char)-35,
    V_LOCAL, 0, V_LOAD, V_RET,
};

union node { long l; void *p; };

#define PLAIN_ADD(x, y) ((x) + (y))
#define PLAIN_STEP(n) pc += (n)
#define RESPELLED_ADD(x, y) (((x) ^ (y)) + 2 * ((x) & (y)))
#define RESPELLED_STEP(n) pc = (unsigned char *)(((unsigned long)pc | (n)) + ((unsigned long)pc & (n)))

#define INTERPRETER(code, ADD, STEP)                                                           \
    char locals[32];                                                                           \
    union node stack[16], *sp = stack;                                                         \
    unsigned char *pc = code;                                                                  \
    for (;;)                                                                                   \
        switch (*pc) {                                                                         \
        case V_A: (sp + 1)->l = a; sp++; STEP(1); break;                                       \
        case V_B: (sp + 1)->l = b; sp++; STEP(1); break;                                       \
        case V_CONST: (sp + 1)->l = pc[1]; sp++; STEP(2); break;                               \
        case V_LOCAL: (sp + 1)->p = locals + pc[1]; sp++; STEP(2); break;                      \
        case V_LOAD: sp->l = *(long *)sp->p; STEP(1); break;                                   \
        case V_STORE: *(long *)sp->p = (sp - 1)->l; sp -= 2; STEP(1); break;                   \
        case V_ADD: (sp - 1)->l = ADD((sp - 1)->l, sp->l); sp--; STEP(1); break;               \
        case V_MUL: (sp - 1)->l = (sp - 1)->l * sp->l; sp--; STEP(1); break;                   \
        case V_AND: (sp - 1)->l = (sp - 1)->l & sp->l; sp--; STEP(1); break;                   \
        case V_XOR: (sp - 1)->l = (sp - 1)->l ^ sp->l; sp--; STEP(1); break;                   \
        case V_LT: (sp - 1)->l = (sp - 1)->l < sp->l; sp--; STEP(1); break;                    \
        case V_BRF: STEP(2); if (!sp->l) pc += (signed char)pc[-1]; sp--; break;               \
        case V_GOTO: pc += 2 + (signed char)pc[1]; break;                                      \
        case V_RET: return sp->l;                                                              \
        }

long respelled_then_virtualized(long a, long b) { INTERPRETER(respelled_sum, PLAIN_ADD, PLAIN_STEP) }
long virtualized_then_respelled(long a, long b) { INTERPRETER(plain_sum, RESPELLED_ADD, RESPELLED_STEP) }
long respelled_around_the_vm(long a, long b) { INTERPRETER(respelled_loop, RESPELLED_ADD, RESPELLED_STEP) }

int main(void)
{
    return !(respelled_then_virtualized(1234567, 9) == 1234576
             && virtualized_then_respelled(1234567, 9) == 1234581
             && respelled_around_the_vm(1234567, 9) == 11111103);
}
