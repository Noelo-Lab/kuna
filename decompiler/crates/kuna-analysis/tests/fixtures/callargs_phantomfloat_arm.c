/* gcc 12.2 -O2 -ffreestanding -fno-stack-protector -shared -nostdlib. peek leaves its result register as it found
 * it on one path, which recovers as a first double parameter it hands back. No caller passes one. */
#define NI __attribute__((noinline, noclone))
typedef struct { int pad[9]; int line; double value; int ch; } S;
static NI double peek(S *s, int kind) {
    s->line++;
    if (s->ch == kind)
        return s->value;
}
int word(S *s, int n) {
    if (peek(s, 7) > 3.0) n++;
    s->ch = n;
    if (peek(s, n) > 4.0) n++;
    return n;
}
