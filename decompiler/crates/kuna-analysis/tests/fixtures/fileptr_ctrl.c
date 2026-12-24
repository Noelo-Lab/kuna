/* fileptr_ctrl fixture: a stream object's control call, whose one void *
 * argument is a stream, the address where the caller wants the stream
 * written, or a file name, by command (the shape of a file BIO's ctrl).
 * The stream record and functions are declared here, so no SDK or runtime
 * header is needed.
 * Built with Ubuntu clang 14.0.0, llvm-dlltool 14 and lld-link (the Rust
 * toolchain's `rust-lld -flavor link`), against the import libraries of
 * fileptr.c:
 *   clang --target=i686-pc-windows-msvc -O1 -fno-builtin -c fileptr_ctrl.c -o c32.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib /safeseh:no c32.obj msvcrt_i386.lib /out:fileptr_ctrl_i386.exe
 *   clang --target=x86_64-pc-windows-msvc -O1 -fno-builtin -c fileptr_ctrl.c -o c64.obj
 *   lld-link /entry:start /subsystem:console /nodefaultlib c64.obj msvcrt_x86_64.lib /out:fileptr_ctrl_x86_64.exe */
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

FILE *fopen(const char *, const char *);
int fclose(FILE *);
int fgetc(FILE *);
int _fileno(FILE *);

struct box {
    int shutdown;
    int init;
    FILE *fp;
};

__declspec(noinline) long ctrl(struct box *b, int cmd, void *ptr)
{
    switch (cmd) {
    case 1: /* take this stream */
        b->fp = (FILE *)ptr;
        b->init = 1;
        return _fileno((FILE *)ptr);
    case 2: /* write the stream where the caller asks */
        if (ptr)
            *(FILE **)ptr = b->fp;
        return 1;
    case 3: /* open this name */
        b->fp = fopen((const char *)ptr, "rb");
        b->init = b->fp != 0;
        return b->init;
    case 4:
        return fgetc(b->fp);
    case 5:
        if (b->shutdown)
            fclose(b->fp);
        return 1;
    }
    return 0;
}

int start(void)
{
    struct box b = { 1, 0, 0 };
    FILE *f = 0;
    long r = ctrl(&b, 3, "in.txt");
    r += ctrl(&b, 2, &f);
    r += ctrl(&b, 1, f);
    r += ctrl(&b, 4, 0);
    r += ctrl(&b, 5, 0);
    return (int)r;
}
