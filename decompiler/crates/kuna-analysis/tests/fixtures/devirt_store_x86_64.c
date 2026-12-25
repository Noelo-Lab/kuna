enum { V_ARG = 1, V_CONST, V_LOCAL, V_LOAD, V_STORE, V_ADD, V_XOR, V_AND, V_BRF, V_GOTO, V_RET };

#define NUMBER(n) V_CONST, (n) & 0xff, ((n) >> 8) & 0xff, ((n) >> 16) & 0xff, ((n) >> 24) & 0xff
#define UNLESS_ODD V_ARG, NUMBER(1), V_AND, V_BRF
#define VALUE 0
#define POINTER 16
#define KEY 24

unsigned char keyed_program[] = {
    V_ARG, V_LOCAL, VALUE, V_STORE,
    UNLESS_ODD, 21,
    V_LOCAL, VALUE, NUMBER(0x55), V_XOR, V_LOCAL, POINTER, V_STORE,
    NUMBER(0x55), V_LOCAL, KEY, V_STORE, V_GOTO, 13,
    V_LOCAL, VALUE, V_LOCAL, POINTER, V_STORE,
    NUMBER(0), V_LOCAL, KEY, V_STORE,
    V_ARG, NUMBER(5), V_ADD, V_LOCAL, POINTER, V_LOAD, V_LOCAL, KEY, V_LOAD, V_XOR, V_STORE,
    V_LOCAL, VALUE, V_LOAD, V_RET,
};

unsigned char branched_program[] = {
    V_ARG, V_LOCAL, VALUE, V_STORE,
    UNLESS_ODD, 19,
    V_LOCAL, VALUE, NUMBER(0x1234567), V_XOR, NUMBER(0x111), V_ADD, V_LOCAL, POINTER, V_STORE, V_GOTO, 11,
    V_LOCAL, VALUE, NUMBER(0x222), V_ADD, V_LOCAL, POINTER, V_STORE,
    UNLESS_ODD, 25,
    V_ARG, NUMBER(5), V_ADD, V_LOCAL, POINTER, V_LOAD, NUMBER(-0x111), V_ADD, NUMBER(0x1234567), V_XOR, V_STORE, V_GOTO, 17,
    V_ARG, NUMBER(9), V_ADD, V_LOCAL, POINTER, V_LOAD, NUMBER(-0x222), V_ADD, V_STORE,
    V_LOCAL, VALUE, V_LOAD, V_RET,
};

union node { long l; void *p; };

#define INTERPRETER(code)                                                                      \
    char locals[32];                                                                           \
    union node stack[16], *sp = stack;                                                         \
    unsigned char *pc = code;                                                                  \
    for (;;)                                                                                   \
        switch (*pc) {                                                                         \
        case V_ARG: (sp + 1)->l = a; sp++; pc += 1; break;                                     \
        case V_CONST: (sp + 1)->l = *(int *)(pc + 1); sp++; pc += 5; break;                    \
        case V_LOCAL: (sp + 1)->p = locals + pc[1]; sp++; pc += 2; break;                      \
        case V_LOAD: sp->l = *(long *)sp->p; pc += 1; break;                                   \
        case V_STORE: *(long *)sp->p = (sp - 1)->l; sp -= 2; pc += 1; break;                   \
        case V_ADD: (sp - 1)->l = (sp - 1)->l + sp->l; sp--; pc += 1; break;                   \
        case V_XOR: (sp - 1)->l = (sp - 1)->l ^ sp->l; sp--; pc += 1; break;                   \
        case V_AND: (sp - 1)->l = (sp - 1)->l & sp->l; sp--; pc += 1; break;                   \
        case V_BRF: pc += 2; if (!sp->l) pc += (signed char)pc[-1]; sp--; break;               \
        case V_GOTO: pc += 2 + (signed char)pc[1]; break;                                      \
        case V_RET: return sp->l;                                                              \
        }

long store_through_a_keyed_address(long a) { INTERPRETER(keyed_program) }
long store_on_each_branch(long a) { INTERPRETER(branched_program) }

int main(void)
{
    return !(store_through_a_keyed_address(7) == 12 && store_through_a_keyed_address(8) == 13
             && store_on_each_branch(7) == 12 && store_on_each_branch(8) == 17);
}
