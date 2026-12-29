/* See README.md. */
__attribute__((noinline)) int ten(int a, int b, int c, int d, int e, int f, int g, int h, int i, int j) {
  return a - b + c * d - e + f * g - h * i + j;
}

/* Stores every value it passes as well, so no register argument is used by the call alone. */
int stored(int *out, int *in) {
  int d = in[0], e = in[1], f = in[2], g = in[3], h = in[4], i = in[5], j = in[6];
  out[0] = d;
  out[1] = e;
  out[2] = f;
  out[3] = g;
  out[4] = h;
  out[5] = i;
  out[6] = j;
  return ten(1, 2, 3, d, e, f, g, h, i, j) + 1;
}

#ifdef __x86_64__
/* Pops its last stack argument into a register that it returns with rax. */
__asm__(".intel_syntax noprefix\n.text\n.globl popped\n.type popped, @function\npopped:\n"
        "push rsi\npush 9\npush 8\npush rdi\n"
        "mov edi, 1\nmov esi, 2\nmov edx, 3\nmov ecx, 4\nmov r8d, 5\nmov r9d, 6\ncall ten\n"
        "pop rcx\npop rcx\npop rcx\npop rdx\nadd eax, 1\nret\n.size popped, . - popped\n.att_syntax\n");
#endif
