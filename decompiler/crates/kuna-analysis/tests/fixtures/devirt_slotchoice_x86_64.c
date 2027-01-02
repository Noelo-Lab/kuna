enum { V_A = 1, V_CONST, V_KEEP, V_ADD, V_XOR, V_RET };

const unsigned char keep_and_add[] = {
    V_CONST, 6, V_CONST, 3, V_XOR, V_A, V_CONST, 0, V_ADD, V_KEEP, V_ADD, V_RET,
};

typedef unsigned long long word;

word keep(word a)
{
    word stack[16], *sp = stack, kept[2];
    const unsigned char *pc = keep_and_add;
    for (;;)
        switch (*pc) {
        case V_A: *++sp = a; pc += 1; break;
        case V_CONST: *++sp = pc[1]; pc += 2; break;
        case V_KEEP:
            kept[0] = *sp + 1;
            kept[1] = *sp + 2;
            *(word *)((char *)&kept[0]
                + 8 * (word)((*sp < 100) & (*sp < 200) & (*sp < 300) & (*sp < 400) & (*sp < 500) & (*sp < 600)
                    & (*sp < 700) & (*sp < 800) & (*sp < 900) & (*sp < 1000) & (*sp < 1100) & (*sp < 1200))) = *sp * 9;
            *sp = kept[0] * 5 + kept[1];
            pc += 1;
            break;
        case V_ADD: sp[-1] += *sp; sp--; pc += 1; break;
        case V_XOR: sp[-1] ^= *sp; sp--; pc += 1; break;
        case V_RET: return *sp;
        }
}

int main(void)
{
    for (word a = 0; a < 2000; a++) {
        word expected = a < 100 ? (a + 1) * 5 + a * 9 : a * 9 * 5 + a + 2;
        if (keep(a) != expected + 5)
            return 1;
    }
    return 0;
}
