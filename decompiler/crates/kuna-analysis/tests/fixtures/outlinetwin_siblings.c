/* kuna `outline report` refusal fixture (issue #1972): functions written
   alike that are not inlined copies of one another, beside four real copies.
   - get_ip and get_hex share a lookup loop and tail-call different functions
     (to_ip, to_int); each is all of its own body.
   - down_all and flush_all differ in one flag: flush_all's `or $0x20,%esi`
     changes the argument register of the calls in down_all's body, so it
     does not repeat down_all.
   - ip_of, ip_user and int_user (assembly below, so the copies are exact):
     ip_user is a counter bump followed by a copy of ip_of, which tail-calls
     to_ip, and is reported.  int_user bumps the counter and runs the same
     lookup, but tail-calls to_int, so it does not repeat ip_of.
   - mix_of, mix_user and mix_reg (assembly) call mix7, whose seventh argument
     is pushed: mix_of and mix_user push 0 and mix_user's copy is reported;
     mix_reg pushes a register instead, so it does not repeat mix_of.
   - fifo_of and fifo_close (assembly, in gcc -O0's frame-pointer style) clear
     a slot of a list and count it; fifo_close also calls close_fd in the
     middle, so it does not repeat fifo_of: the instructions a scheduler
     interleaves into a copy are loads and moves, not calls.
   - list_enabled is list_builtins with one more test in its loop, a branch
     into the copy, so it does not repeat list_builtins.
   - any_open and any_closed (assembly, gcc -O0 style) scan a list for a
     flag; any_closed negates the flag with an `xorl $1, %eax` that rewrites a
     value any_open goes on to test, so it does not repeat any_open.
   - user_call and w4 inline helper_call and helper_loop, which are also kept
     out of line, and are reported.  gcc places user_call's own `addl` and
     `xor` after the body and its ret before a block of helper_call, and w4's
     store to hits between helper_loop's loop and its last shift.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -o outlinetwin_siblings_gcc_O2_x86_64 outlinetwin_siblings.c
   SHA-256 f60f8d49ed8a25172ec0284413b9636ba5ca792a012ae8dba0828bf040e14bf0  */

struct opt { unsigned char key; char *val; };

__attribute__((noinline)) int to_int(const char *s, int base)
{
    int v = 0;
    while (*s >= '0' && *s <= '9')
        v = v * base + (*s++ - '0');
    return v;
}

__attribute__((noinline)) unsigned to_ip(const char *s)
{
    unsigned v = 0;
    while (*s)
        v = (v << 8) | (unsigned char)*s++;
    return v;
}

unsigned get_ip(unsigned char n, struct opt *o, unsigned char k, unsigned d)
{
    for (int i = 0; i < n; i++)
        if (o[i].key == k)
            return o[i].val ? to_ip(o[i].val) : d;
    return d;
}

int get_hex(unsigned char n, struct opt *o, unsigned char k, int d)
{
    for (int i = 0; i < n; i++)
        if (o[i].key == k)
            return o[i].val ? to_int(o[i].val, 16) : d;
    return d;
}

__attribute__((noinline)) int mix7(int a, int b, int c, int d, int e, int f, int *g)
{
    return a + b * c - d + (e ^ f) + (g != 0);
}

int bumps;
int *fd_list;
int fd_count;

__attribute__((noinline)) int close_fd(int fd) { return fd + bumps; }

__attribute__((noinline)) int next_item(int *it) { return (*it)-- > 0; }
__attribute__((noinline)) int act(int x, int flags) { return x * 3 + flags; }

int down_all(int n, int flags)
{
    int it = n, s = 0;
    while (next_item(&it)) {
        int f = it * 7 + s;
        if (f > 100)
            f -= 50;
        s += act(f, flags);
        s ^= s >> 2;
    }
    return s;
}

int flush_all(int n, int flags)
{
    int it = n, s = 0;
    while (next_item(&it)) {
        int f = it * 7 + s;
        if (f > 100)
            f -= 50;
        s += act(f, flags | 0x20);
        s ^= s >> 2;
    }
    return s;
}

/* unsigned ip_of(unsigned char n, struct opt *o, unsigned char k, unsigned d)
   is get_ip's loop; ip_user and int_user take a fifth argument, int *uses. */
__asm__(
    ".text\n"
    ".p2align 4\n"
    ".globl ip_of\n"
    ".type ip_of, @function\n"
    "ip_of:\n"
    "  movl %ecx, %eax\n"
    "  testb %dil, %dil\n"
    "  je 1f\n"
    "  movzbl %dil, %edi\n"
    "  subl $1, %edi\n"
    "  salq $4, %rdi\n"
    "  leaq 16(%rsi,%rdi), %rdi\n"
    "  jmp 3f\n"
    "2: addq $16, %rsi\n"
    "  cmpq %rdi, %rsi\n"
    "  je 1f\n"
    "3: cmpb %dl, (%rsi)\n"
    "  jne 2b\n"
    "  movq 8(%rsi), %rdi\n"
    "  testq %rdi, %rdi\n"
    "  je 1f\n"
    "  jmp to_ip\n"
    "1: ret\n"
    ".size ip_of, .-ip_of\n"
    ".p2align 4\n"
    ".globl ip_user\n"
    ".type ip_user, @function\n"
    "ip_user:\n"
    "  addl $1, (%r8)\n"
    "  movl %ecx, %eax\n"
    "  testb %dil, %dil\n"
    "  je 1f\n"
    "  movzbl %dil, %edi\n"
    "  subl $1, %edi\n"
    "  salq $4, %rdi\n"
    "  leaq 16(%rsi,%rdi), %rdi\n"
    "  jmp 3f\n"
    "2: addq $16, %rsi\n"
    "  cmpq %rdi, %rsi\n"
    "  je 1f\n"
    "3: cmpb %dl, (%rsi)\n"
    "  jne 2b\n"
    "  movq 8(%rsi), %rdi\n"
    "  testq %rdi, %rdi\n"
    "  je 1f\n"
    "  jmp to_ip\n"
    "1: ret\n"
    ".size ip_user, .-ip_user\n"
    ".p2align 4\n"
    ".globl int_user\n"
    ".type int_user, @function\n"
    "int_user:\n"
    "  addl $1, (%r8)\n"
    "  movl %ecx, %eax\n"
    "  testb %dil, %dil\n"
    "  je 1f\n"
    "  movzbl %dil, %edi\n"
    "  subl $1, %edi\n"
    "  salq $4, %rdi\n"
    "  leaq 16(%rsi,%rdi), %rdi\n"
    "  jmp 3f\n"
    "2: addq $16, %rsi\n"
    "  cmpq %rdi, %rsi\n"
    "  je 1f\n"
    "3: cmpb %dl, (%rsi)\n"
    "  jne 2b\n"
    "  movq 8(%rsi), %rdi\n"
    "  testq %rdi, %rdi\n"
    "  je 1f\n"
    "  movl $10, %esi\n"
    "  jmp to_int\n"
    "1: ret\n"
    ".size int_user, .-int_user\n"
    ".p2align 4\n"
    ".globl mix_of\n"
    ".type mix_of, @function\n"
    "mix_of:\n"
    "  movl %edi, %eax\n"
    "  imull $13, %eax, %eax\n"
    "  addl %esi, %eax\n"
    "  movl %eax, %r9d\n"
    "  xorl %edx, %r9d\n"
    "  movl %r9d, %r8d\n"
    "  shrl $3, %r8d\n"
    "  subl %edi, %r8d\n"
    "  movl %esi, %ecx\n"
    "  sarl $2, %ecx\n"
    "  orl %edx, %ecx\n"
    "  movl %edx, %edi\n"
    "  movl %eax, %esi\n"
    "  movl %r8d, %edx\n"
    "  pushq $0\n"
    "  call mix7\n"
    "  addq $8, %rsp\n"
    "  addl $5, %eax\n"
    "  ret\n"
    ".size mix_of, .-mix_of\n"
    ".p2align 4\n"
    ".globl mix_user\n"
    ".type mix_user, @function\n"
    "mix_user:\n"
    "  addl $1, bumps(%rip)\n"
    "  movl %edi, %eax\n"
    "  imull $13, %eax, %eax\n"
    "  addl %esi, %eax\n"
    "  movl %eax, %r9d\n"
    "  xorl %edx, %r9d\n"
    "  movl %r9d, %r8d\n"
    "  shrl $3, %r8d\n"
    "  subl %edi, %r8d\n"
    "  movl %esi, %ecx\n"
    "  sarl $2, %ecx\n"
    "  orl %edx, %ecx\n"
    "  movl %edx, %edi\n"
    "  movl %eax, %esi\n"
    "  movl %r8d, %edx\n"
    "  pushq $0\n"
    "  call mix7\n"
    "  addq $8, %rsp\n"
    "  addl $5, %eax\n"
    "  ret\n"
    ".size mix_user, .-mix_user\n"
    ".p2align 4\n"
    ".globl mix_reg\n"
    ".type mix_reg, @function\n"
    "mix_reg:\n"
    "  addl $1, bumps(%rip)\n"
    "  movl %edi, %eax\n"
    "  imull $13, %eax, %eax\n"
    "  addl %esi, %eax\n"
    "  movl %eax, %r9d\n"
    "  xorl %edx, %r9d\n"
    "  movl %r9d, %r8d\n"
    "  shrl $3, %r8d\n"
    "  subl %edi, %r8d\n"
    "  movl %esi, %ecx\n"
    "  sarl $2, %ecx\n"
    "  orl %edx, %ecx\n"
    "  movl %edx, %edi\n"
    "  movl %eax, %esi\n"
    "  movl %r8d, %edx\n"
    "  pushq %rcx\n"
    "  call mix7\n"
    "  addq $8, %rsp\n"
    "  addl $5, %eax\n"
    "  ret\n"
    ".size mix_reg, .-mix_reg\n"
    ".p2align 4\n"
    ".globl fifo_of\n"
    ".type fifo_of, @function\n"
    "fifo_of:\n"
    "  pushq %rbp\n"
    "  movq %rsp, %rbp\n"
    "  movl %edi, -4(%rbp)\n"
    "  movq fd_list(%rip), %rdx\n"
    "  movl -4(%rbp), %eax\n"
    "  cltq\n"
    "  salq $2, %rax\n"
    "  addq %rdx, %rax\n"
    "  movl (%rax), %eax\n"
    "  testl %eax, %eax\n"
    "  je 1f\n"
    "  movq fd_list(%rip), %rdx\n"
    "  movl -4(%rbp), %eax\n"
    "  cltq\n"
    "  salq $2, %rax\n"
    "  addq %rdx, %rax\n"
    "  movl $0, (%rax)\n"
    "  movl fd_count(%rip), %eax\n"
    "  subl $1, %eax\n"
    "  movl %eax, fd_count(%rip)\n"
    "1: nop\n"
    "  popq %rbp\n"
    "  ret\n"
    ".size fifo_of, .-fifo_of\n"
    ".p2align 4\n"
    ".globl fifo_close\n"
    ".type fifo_close, @function\n"
    "fifo_close:\n"
    "  pushq %rbp\n"
    "  movq %rsp, %rbp\n"
    "  subq $16, %rsp\n"
    "  addl $1, bumps(%rip)\n"
    "  movl %edi, -4(%rbp)\n"
    "  movq fd_list(%rip), %rdx\n"
    "  movl -4(%rbp), %eax\n"
    "  cltq\n"
    "  salq $2, %rax\n"
    "  addq %rdx, %rax\n"
    "  movl (%rax), %eax\n"
    "  testl %eax, %eax\n"
    "  je 1f\n"
    "  movl -4(%rbp), %eax\n"
    "  movl %eax, %edi\n"
    "  call close_fd\n"
    "  movq fd_list(%rip), %rdx\n"
    "  movl -4(%rbp), %eax\n"
    "  cltq\n"
    "  salq $2, %rax\n"
    "  addq %rdx, %rax\n"
    "  movl $0, (%rax)\n"
    "  movl fd_count(%rip), %eax\n"
    "  subl $1, %eax\n"
    "  movl %eax, fd_count(%rip)\n"
    "1: nop\n"
    "  leave\n"
    "  ret\n"
    ".size fifo_close, .-fifo_close\n"
    ".p2align 4\n"
    ".globl any_open\n"
    ".type any_open, @function\n"
    "any_open:\n"
    "  pushq %rbp\n"
    "  movq %rsp, %rbp\n"
    "  movq %rdi, -24(%rbp)\n"
    "  movq %rsi, -32(%rbp)\n"
    "  movq $0, -8(%rbp)\n"
    "  jmp 2f\n"
    "1:\n"
    "  movq -8(%rbp), %rax\n"
    "  salq $4, %rax\n"
    "  movq %rax, %rdx\n"
    "  movq -24(%rbp), %rax\n"
    "  addq %rdx, %rax\n"
    "  movl (%rax), %eax\n"
    "  testl %eax, %eax\n"
    "  js 3f\n"
    "  movq -8(%rbp), %rax\n"
    "  salq $4, %rax\n"
    "  movq %rax, %rdx\n"
    "  movq -24(%rbp), %rax\n"
    "  addq %rdx, %rax\n"
    "  movzbl 4(%rax), %eax\n"
    "  testb %al, %al\n"
    "  je 3f\n"
    "  movl $1, %eax\n"
    "  jmp 4f\n"
    "3:\n"
    "  addq $1, -8(%rbp)\n"
    "2:\n"
    "  movq -8(%rbp), %rax\n"
    "  cmpq -32(%rbp), %rax\n"
    "  jb 1b\n"
    "  movl $0, %eax\n"
    "4:\n"
    "  popq %rbp\n"
    "  ret\n"
    ".size any_open, .-any_open\n"
    ".p2align 4\n"
    ".globl any_closed\n"
    ".type any_closed, @function\n"
    "any_closed:\n"
    "  pushq %rbp\n"
    "  movq %rsp, %rbp\n"
    "  movq %rdi, -24(%rbp)\n"
    "  movq %rsi, -32(%rbp)\n"
    "  movq $0, -8(%rbp)\n"
    "  jmp 2f\n"
    "1:\n"
    "  movq -8(%rbp), %rax\n"
    "  salq $4, %rax\n"
    "  movq %rax, %rdx\n"
    "  movq -24(%rbp), %rax\n"
    "  addq %rdx, %rax\n"
    "  movl (%rax), %eax\n"
    "  testl %eax, %eax\n"
    "  js 3f\n"
    "  movq -8(%rbp), %rax\n"
    "  salq $4, %rax\n"
    "  movq %rax, %rdx\n"
    "  movq -24(%rbp), %rax\n"
    "  addq %rdx, %rax\n"
    "  movzbl 4(%rax), %eax\n"
    "  xorl $1, %eax\n"
    "  testb %al, %al\n"
    "  je 3f\n"
    "  movl $1, %eax\n"
    "  jmp 4f\n"
    "3:\n"
    "  addq $1, -8(%rbp)\n"
    "2:\n"
    "  movq -8(%rbp), %rax\n"
    "  cmpq -32(%rbp), %rax\n"
    "  jb 1b\n"
    "  movl $0, %eax\n"
    "4:\n"
    "  popq %rbp\n"
    "  ret\n"
    ".size any_closed, .-any_closed\n");

struct builtin { const char *name; int (*function)(int); int flags; };
struct strlist { char **list; int size; int count; };
struct itemlist { int flags; struct strlist *slist; };
struct builtin builtins_tab[6];
int num_builtins;
char *names_buf[8];
struct strlist names_list;

__attribute__((noinline)) struct strlist *strlist_make(int n)
{
    names_list.list = names_buf;
    names_list.size = n;
    names_list.count = 0;
    return &names_list;
}

int list_builtins(struct itemlist *it)
{
    struct strlist *sl = strlist_make(num_builtins);
    int i, n;
    for (i = n = 0; i < num_builtins; i++)
        if (builtins_tab[i].function)
            sl->list[n++] = (char *)builtins_tab[i].name;
    sl->list[sl->count = n] = 0;
    it->slist = sl;
    it->flags |= 0x20;
    return 0;
}

int list_enabled(struct itemlist *it)
{
    struct strlist *sl = strlist_make(num_builtins);
    int i, n;
    for (i = n = 0; i < num_builtins; i++)
        if (builtins_tab[i].function && (builtins_tab[i].flags & 1))
            sl->list[n++] = (char *)builtins_tab[i].name;
    sl->list[sl->count = n] = 0;
    it->slist = sl;
    it->flags |= 0x20;
    return 0;
}

struct node { int key; int val; struct node *next; unsigned char tag[8]; };
int total, hits;
__attribute__((noinline)) int ext(int x) { return x * 7 + total; }

int helper_call(struct node *n);
__attribute__((always_inline)) inline int helper_call(struct node *n)
{
    int s = 0;
    for (struct node *p = n; p; p = p->next) {
        if (p->key > 10)
            s += p->val * 3;
        else
            s ^= p->tag[p->key & 7];
    }
    int r = ext(s);
    total += r;
    return (r >> 3) + s * 5 + n->tag[2];
}

int helper_loop(struct node *n, int k);
__attribute__((always_inline)) inline int helper_loop(struct node *n, int k)
{
    int s = k;
    for (struct node *p = n; p; p = p->next) {
        s = s * 31 + p->val;
        if (p->tag[1] == k)
            s ^= p->key << 2;
        else
            s -= p->tag[3];
    }
    return s ^ (s >> 7);
}

int user_call(struct node *n, int *cnt) { int r = helper_call(n); *cnt += 1; return r ^ 5; }
int w4(struct node *n, int k, int *cnt) { int r = helper_loop(n, k); hits = 1; return r; }

unsigned ip_of(unsigned char, struct opt *, unsigned char, unsigned);
unsigned ip_user(unsigned char, struct opt *, unsigned char, unsigned, int *);
int int_user(unsigned char, struct opt *, unsigned char, int, int *);
int mix_of(int, int, int);
int mix_user(int, int, int);
int mix_reg(int, int, int);
void fifo_of(int);
void fifo_close(int);
int any_open(const int *, unsigned long);
int any_closed(const int *, unsigned long);

int main(int argc, char **argv)
{
    struct opt o[4] = { { 1, argv[0] }, { 2, 0 }, { 3, argv[0] }, { 4, 0 } };
    struct node nd = { argc, 2, 0, { 1, 2, 3, 4, 5, 6, 7, 8 } };
    struct itemlist il = { 0, 0 };
    num_builtins = argc;
    int uses = 0, fds[4] = { 1, 1, 1, 1 };
    fd_list = fds;
    fd_count = 4;
    fifo_of(argc);
    fifo_close(argc + 1);
    return (int)get_ip(4, o, argc, 1) + get_hex(4, o, argc, 2) + down_all(argc, 1)
         + flush_all(argc, 2) + (int)ip_of(4, o, argc, 3) + (int)ip_user(4, o, argc, 4, &uses)
         + int_user(4, o, argc, 5, &uses) + uses + mix_of(argc, 2, 3) + mix_user(argc, 4, 5)
         + mix_reg(argc, 6, 7) + bumps + fd_count + helper_call(&nd) + helper_loop(&nd, argc)
         + user_call(&nd, &uses) + w4(&nd, argc, &uses) + list_builtins(&il) + list_enabled(&il)
         + any_open(fds, 1) + any_closed(fds, 1);
}
