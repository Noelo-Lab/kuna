enum { V_A = 1, V_CONST, V_ADD, V_OR, V_BELOW, V_HIGHEST, V_LOWEST, V_JUMP_UNLESS, V_RET };

unsigned char known[] = {
    V_A, V_CONST, 0x40, V_HIGHEST, V_ADD, V_CONST, 0x20, V_LOWEST, V_ADD, V_RET,
};

unsigned char unknown[] = {
    V_A, V_CONST, 1, V_OR, V_HIGHEST, V_CONST, 9, V_BELOW, V_JUMP_UNLESS, 3,
    V_CONST, 0x11, V_RET,
    V_CONST, 0x22, V_RET,
};

typedef unsigned long long word;

#define INTERPRETER(code)                                                                  \
    word stack[16], *sp = stack;                                                           \
    unsigned char *pc = code;                                                              \
    for (;;)                                                                               \
        switch (*pc) {                                                                     \
        case V_A: *++sp = a; pc += 1; break;                                               \
        case V_CONST: *++sp = pc[1]; pc += 2; break;                                       \
        case V_ADD: sp--; *sp += sp[1]; pc += 1; break;                                    \
        case V_OR: sp--; *sp |= sp[1]; pc += 1; break;                                     \
        case V_BELOW: sp--; *sp = *sp < sp[1]; pc += 1; break;                             \
        case V_HIGHEST: __asm__("bsrq %1, %0" : "=a"(*sp) : "d"(*sp) : "cc"); pc += 1; break; \
        case V_LOWEST: __asm__("bsfq %1, %0" : "=a"(*sp) : "d"(*sp) : "cc"); pc += 1; break;  \
        case V_JUMP_UNLESS: pc += 2; if (!*sp) pc += pc[-1]; sp--; break;                  \
        case V_RET: return *sp;                                                            \
        }

word scan_known(word a)
{
    INTERPRETER(known)
}

word scan_unknown(word a)
{
    INTERPRETER(unknown)
}

int main(void)
{
    for (word a = 0; a < 2000; a++)
        if (scan_known(a) != a + 6 + 5 || scan_unknown(a) != (a < 0x200 ? 0x11 : 0x22))
            return 1;
    return 0;
}
