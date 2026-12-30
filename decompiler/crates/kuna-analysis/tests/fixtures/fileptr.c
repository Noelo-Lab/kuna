/* fileptr fixture: the stream functions of a Microsoft C runtime, declared
 * here under this file's own names so no SDK or runtime header is needed.
 * Against msvcrt.dll the record is the runtime's published stream record,
 * eight members, and __iob_func() returns the runtime's table of them; with
 * -DUCRT the streams come from the Universal CRT's __acrt_iob_func(index),
 * whose one-pointer record is the control that stays unnamed.
 * Built with Ubuntu clang 14.0.0, llvm-dlltool 14 and lld-link (the Rust
 * toolchain's `rust-lld -flavor link`):
 *   llvm-dlltool -m i386 -d msvcrt_streams.def -l msvcrt_i386.lib
 *   llvm-dlltool -m i386:x86-64 -d msvcrt_streams.def -l msvcrt_x86_64.lib
 *   llvm-dlltool -m i386:x86-64 -d ucrt_streams.def -l ucrt_x86_64.lib
 *   clang --target=i686-pc-windows-msvc -O1 -fno-builtin -c fileptr.c -o f32.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib /safeseh:no f32.obj msvcrt_i386.lib /out:fileptr_i386.exe
 *   clang --target=x86_64-pc-windows-msvc -O1 -fno-builtin -c fileptr.c -o f64.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib f64.obj msvcrt_x86_64.lib /out:fileptr_x86_64.exe
 *   clang --target=x86_64-pc-windows-msvc -O1 -fno-builtin -DUCRT -c fileptr.c -o u64.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib u64.obj ucrt_x86_64.lib /out:fileptr_ucrt_x86_64.exe
 * msvcrt_streams.def is `LIBRARY msvcrt.dll`, `EXPORTS`, `__iob_func`, `fopen`, `fclose`,
 * `fgetc`, `fputs`, `fprintf`, `_fileno`; ucrt_streams.def is
 * `LIBRARY api-ms-win-crt-stdio-l1-1-0.dll`, `EXPORTS`, `__acrt_iob_func`, `fopen`, `fclose`,
 * `fgetc`, `fputs`. */
#ifdef UCRT
typedef struct _iobuf { void *_Placeholder; } FILE;
FILE *__acrt_iob_func(unsigned);
#define STREAM(i) __acrt_iob_func(i)
#else
struct _iobuf {
    char *_ptr;
    int _cnt;
    char *_base;
    int _flag;
    int _file;
    int _charbuf;
    int _bufsiz;
    char *_tmpfname;
};
typedef struct _iobuf FILE;
FILE *__iob_func(void);
int fprintf(FILE *, const char *, ...);
#define STREAM(i) (&__iob_func()[i])
#endif

FILE *fopen(const char *, const char *);
int fclose(FILE *);
int fgetc(FILE *);
int fputs(const char *, FILE *);
int _fileno(FILE *);

__declspec(noinline) int count(const char *path)
{
    FILE *f = fopen(path, "rb");
    int n = 0;
    if (!f)
        return -1;
    while (fgetc(f) != -1)
        n++;
    fclose(f);
    return n;
}

__declspec(noinline) void report(const char *path, int n)
{
#ifndef UCRT
    fprintf(STREAM(2), "%s: %d\n", path, n);
#endif
    fputs("done\n", STREAM(1));
}

#ifndef UCRT
/* Reads the stream record's members as the runtime's own flush does. */
__declspec(noinline) int pending(FILE *f)
{
    if (_fileno(f) < 0)
        return 0;
    if ((f->_flag & 3) == 2 && (f->_flag & 0x108))
        return (int)(f->_ptr - f->_base);
    return 0;
}
#endif

/* One pointer that is a stream or a string, as mingw's scanf core keeps its
 * source: the string path reads bytes through what fgetc calls a FILE *. */
struct source {
    void *src;
    int is_string;
};

__declspec(noinline) int next(struct source *s)
{
    void *p = s->src;
    if (s->is_string) {
        int c = *(const unsigned char *)p;
        if (c)
            s->src = (char *)p + 1;
        return c;
    }
    return fgetc((FILE *)p);
}

int start(void)
{
    struct source in = { "ab", 1 };
    int n = count("in.txt");
    report("in.txt", n);
    n += next(&in);
#ifndef UCRT
    n += pending(STREAM(1));
#endif
    return n;
}
