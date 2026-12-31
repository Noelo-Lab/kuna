enum { ARG = 0x31, CONST, SELECT, ADD, DUP, DROP, RET };

static const unsigned char code[] = {
    CONST, 5,  ARG, 0,  CONST, 9,  SELECT, 0,  RET, 0,
};

typedef unsigned long long word;

word pick(word a) {
    word stack[16], *sp = stack;
    const unsigned char *pc = code;
    for (;;) {
        unsigned char op = pc[0], operand = pc[1];
        pc += 2;
        switch (op) {
        case ARG: *++sp = a; break;
        case CONST: *++sp = operand; break;
        case SELECT:
            __asm__("testq %1, %1\n\tcmovneq %2, %0" : "+r"(sp[-2]) : "r"(sp[-1]), "r"(sp[0]) : "cc");
            sp -= 2;
            break;
        case ADD: sp--; *sp += sp[1]; break;
        case DUP: sp++; *sp = sp[-1]; break;
        case DROP: sp--; break;
        case RET: return *sp;
        }
    }
}
