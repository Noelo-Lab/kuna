/* clang 14: clang --target=aarch64-linux-gnu -O2 -fPIC -fno-stack-protector -ffreestanding -c, then
 * ld.lld -shared -s. clang stores q0-q7 in a variadic's prologue, and the d0 it leaves for snprintf's own tail reads as
 * a first parameter of report. */
#include <stdarg.h>
#define NI __attribute__((noinline))
extern int vsnprintf(char *, unsigned long, const char *, va_list);
extern int snprintf(char *, unsigned long, const char *, ...);
extern void emit(void *, int, const char *);
extern const char *saved(const void *);
static NI void report(void *error, const void *lex, int code, const char *fmt, ...) {
    char text[160], context[160];
    const char *result = text;
    va_list ap;
    if (!error)
        return;
    va_start(ap, fmt);
    vsnprintf(text, sizeof text, fmt, ap);
    text[159] = 0;
    va_end(ap);
    if (lex) {
        const char *s = saved(lex);
        if (s && s[0]) {
            snprintf(context, sizeof context, "%s near '%s'", text, s);
            result = context;
        } else {
            snprintf(context, sizeof context, "%s near end of file", text);
            result = context;
        }
    }
    emit(error, code, result);
}
int check(void *error, const void *lex, int n) {
    if (!lex)
        report(error, 0, 4, "wrong arguments");
    else if (n > 7)
        report(error, lex, n, "%d is too many", n);
    return n;
}
