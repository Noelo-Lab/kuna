/* powerpc-linux-gnu-gcc 12.2 -O2 -ffreestanding -fPIC -shared -nostdlib. act() reads its first parameter only behind a
 * jump table that is not recovered, and pick() hands it on untouched. */
__attribute__((noipa)) void any(void **p, int *e) { p[0] = e; }
__attribute__((noipa)) void act(void **p, int *e) {
    switch (*e) {
    case 9: *e = 6; e[1] = (long)p[2]; break;
    case 10: e[1] = 5; p[1] = e; break;
    case 11: e[2] = 7; p[3] = e; break;
    case 12: e[3] = 8; p[4] = e; break;
    case 13: e[4] = 9; p[5] = e + 3; break;
    case 14: e[5] = 1; p[6] = e + 1; break;
    case 15: any(p, e + 1); break;
    default: break;
    }
}
__attribute__((noipa)) void pick(void **p, int *e) { if (e[4] != e[5]) any(p, e); else act(p, e); }
