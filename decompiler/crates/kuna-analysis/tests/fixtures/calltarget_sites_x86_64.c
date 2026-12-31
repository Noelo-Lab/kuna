/* calltarget_sites_x86_64.so: calls through a record's field whose casts are
 * easy to mistake.
 *
 * sized casts the one argument it passes through `notify`. fetch calls through
 * `post` in a tail gcc -Os shares between two paths, which kuna prints at each
 * return.
 *
 * gcc -Os -fPIC -shared -nostdlib -fno-asynchronous-unwind-tables -Wl,-s \
 *   -Wl,-z,noseparate-code -Wl,--build-id=none \
 *   -o calltarget_sites_x86_64.so calltarget_sites_x86_64.c
 */
struct obj {
    long mode;
    long size;
    unsigned int flags;
    unsigned int count;
    void (*notify)(long);
    void (*post)(struct obj *, char *, long);
};

extern int ready(struct obj *);
extern long direct(struct obj *, unsigned int, char *, long);
extern void reverse(char *, long);
extern int fill(struct obj *, unsigned int);
extern int decode(struct obj *, char *, long, unsigned int);

__attribute__((noinline)) void sized(struct obj *o, int n) {
    o->notify((long)(int)(8 - o->count));
    o->flags = n;
}

__attribute__((noinline)) long fetch(struct obj *o, unsigned int n, char *p, long len) {
    long size = o->size;
    if (!ready(o))
        return -1;
    if (o->mode == 1 && len != -1 && len >= size && !(o->flags & 0x800)) {
        if (direct(o, n, p, size) != size)
            return -1;
        if (!(o->flags & 0x100))
            reverse(p, size);
        o->post(o, p, size);
        return size;
    }
    if (len != -1 && len < size)
        size = len;
    if (fill(o, n) && decode(o, p, size, n / o->count)) {
        o->post(o, p, size);
        return size;
    }
    return -1;
}
