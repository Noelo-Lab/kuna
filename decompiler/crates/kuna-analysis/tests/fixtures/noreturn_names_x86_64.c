/* A program whose own functions carry the names of functions that never return.
 *
 * clang --target=x86_64-linux-gnu -O1 -fPIC -ffreestanding -fno-stack-protector
 *   -fno-asynchronous-unwind-tables -fno-ident -c noreturn_names_x86_64.c -o n.o
 * ld.lld -shared -Bsymbolic -z max-page-size=0x1000 n.o -o noreturn_names_x86_64.so
 * ld.lld -shared -z max-page-size=0x1000 n.o -o noreturn_names_plt_x86_64.so
 *
 * In the second file every call goes through the PLT to the same functions. */
#define NI __attribute__((noinline))

extern int log_line(const char *text);

volatile int count;

/* Listed names whose bodies return: by an instruction, past a call to one that
 * returns, and by a tail call to an import. */
NI void panic(const char *text) { count += text[0]; }
NI void err(int status, const char *text) { panic(text); count += status; }
NI int verr(const char *text) { return log_line(text); }

/* A listed name whose body never returns. */
NI void errx(int status) { for (;;) count = status; }

int use_panic(void) { panic("p"); return count + 101; }
int use_err(void) { err(1, "e"); return count + 102; }
int use_verr(void) { verr("v"); return count + 103; }
int use_errx(int bad) { if (bad) errx(2); return count + 105; }
