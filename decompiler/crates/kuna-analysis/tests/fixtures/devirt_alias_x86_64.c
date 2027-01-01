enum { PUSH = 0x31, ADDR, STORE, LOAD, ADD, SUB, RET };

static const unsigned char code[] = {
    PUSH, 1,  ADDR, 0,  STORE, 0,
    PUSH, 10, ADDR, 1,  STORE, 0,
    ADDR, 0,  LOAD, 0,  PUSH, 10, ADD, 0, RET, 0,
};

int two_pointers(int *p, int *q) {
    int *args[2] = { p, q };
    long stack[8];
    int sp = 0;
    const unsigned char *pc = code;
    for (;;) {
        unsigned char op = pc[0];
        unsigned char operand = pc[1];
        pc += 2;
        switch (op) {
        case PUSH: stack[++sp] = operand; break;
        case ADDR: stack[++sp] = (long)args[operand]; break;
        case STORE: *(int *)stack[sp] = (int)stack[sp - 1]; sp -= 2; break;
        case LOAD: stack[sp] = *(int *)stack[sp]; break;
        case ADD: stack[sp - 1] += stack[sp]; sp--; break;
        case SUB: stack[sp - 1] -= stack[sp]; sp--; break;
        case RET: return (int)stack[sp];
        }
    }
}
