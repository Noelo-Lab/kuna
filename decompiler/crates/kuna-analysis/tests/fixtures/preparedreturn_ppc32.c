/* A value placed in the return register before the stack-protector check
 * reaches the call to the failure handler the image defines. */
extern void fill(char *p, int n);
extern void __stack_chk_fail(void) __attribute__((noreturn));

__attribute__((visibility("hidden"), noreturn)) void __stack_chk_fail_local(void);

int sum(int a, int n) { char buf[32]; fill(buf, n); return a * 3 + buf[n & 31]; }
int twice(int a) { char buf[16]; fill(buf, a); return buf[1] + buf[2]; }

void __stack_chk_fail_local(void) { __stack_chk_fail(); }

int after(int a) { return a + 1; }
