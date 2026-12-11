/* kuna PR 1928 review: functions where a pop the callee's returns prove
   must not replace a declared one, because another call's pop in the same
   function stays a guess. smtp_send calls GCC-local functions that take
   their arguments in EAX/EDX/ECX (their DWARF lays them out on the stack)
   and imports through registers. setfuncs calls checkstack, which has no
   debug information.

   Build (MinGW-w64 GCC 15.2.0): i686-w64-mingw32-gcc -O2 -g
          -fno-tree-loop-distribute-patterns -fno-inline -nostdlib
          -Wl,-e,__start -o dwarfpop_settle_pe_i386.exe
          dwarfpop_settle_pe_i386.c -lkernel32 -lws2_32 */
typedef unsigned short u16;
__declspec(dllimport) char *__stdcall lstrcpyA(char *, const char *);
__declspec(dllimport) int __stdcall lstrlenA(const char *);
__declspec(dllimport) u16 __stdcall htons(u16);
__declspec(dllimport) unsigned long __stdcall inet_addr(const char *);

struct host { struct host *next; char name[64]; };
struct conn { u16 family, port; unsigned addr; };

static __attribute__((noinline, noclone)) unsigned resolve(char *hostname)
{
    unsigned a = inet_addr(hostname);
    if (a == 0xffffffff)
        return 0;
    return a;
}

static __attribute__((noinline, noclone)) int send_server(struct conn *c, char *rcpt, char *dom)
{
    return c->port + lstrlenA(rcpt) + lstrlenA(dom);
}

int smtp_send(struct host *mx, char *rcpt)
{
    char rcpt_domain[256], hostname[256];
    char *at = rcpt;
    struct conn addr;
    while (*at && *at != '@')
        at++;
    if (!*at)
        return 1;
    lstrcpyA(rcpt_domain, at + 1);
    for (; mx; mx = mx->next) {
        addr.addr = resolve(mx->name);
        if (!addr.addr)
            continue;
        addr.family = 2;
        addr.port = htons(25);
        if (send_server(&addr, rcpt, rcpt_domain) == 0)
            return 0;
    }
    lstrcpyA(hostname, rcpt_domain);
    addr.addr = resolve(hostname);
    if (!addr.addr)
        return 1;
    addr.family = 2;
    addr.port = htons(25);
    return send_server(&addr, rcpt, hostname);
}

struct reg { const char *name; int (*func)(void *); };

/* No debug information: assembly that reads three arguments and pops none. */
__asm__(".text\n.globl _checkstack\n_checkstack:\n\tmovl 4(%esp), %eax\n"
        "\tmovl 8(%esp), %ecx\n\taddl 12(%esp), %ecx\n\tmovl %ecx, (%eax)\n\tret\n");
void checkstack(void *L, int n, const char *msg);

__attribute__((noinline, noclone)) void checkversion(void *L, double ver)
{
    if (ver != 503.0)
        *(int *)L = 0;
}

__attribute__((noinline, noclone)) void pushvalue(void *L, int idx)
{
    ((int *)L)[1] += idx;
}

__attribute__((noinline, noclone)) void pushclosure(void *L, int (*fn)(void *), int n)
{
    ((int *)L)[2] += n + (fn != 0);
}

__attribute__((noinline, noclone)) void setfield(void *L, int idx, const char *k)
{
    ((int *)L)[3] += idx + *k;
}

__attribute__((noinline, noclone)) void settop(void *L, int idx)
{
    ((int *)L)[4] = idx;
}

void setfuncs(void *L, const struct reg *l, int nup)
{
    checkversion(L, 503.0);
    checkstack(L, nup, "too many upvalues");
    for (; l->name; l++) {
        int i;
        for (i = 0; i < nup; i++)
            pushvalue(L, -nup);
        pushclosure(L, l->func, nup);
        setfield(L, -(nup + 2), l->name);
    }
    settop(L, -(nup + 1));
}

struct host mx;
int st[8];
struct reg regs[] = {{"a", 0}, {0, 0}};

void _start(void)
{
    smtp_send(&mx, "a@b");
    setfuncs(st, regs, 1);
}
