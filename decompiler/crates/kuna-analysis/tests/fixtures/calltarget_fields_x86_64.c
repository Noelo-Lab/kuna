/* calltarget_fields_x86_64.so: records whose fields are called (DEL-8546).
 *
 * release_one and release_two call through `release` with one argument and
 * with two; notify_one and notify_two call through `notify` alike. finish takes
 * the record and calls through none of its fields.
 *
 * zig cc -target x86_64-linux-gnu.2.38 -O2 -fPIC -shared -fno-sanitize=undefined \
 *   -Wl,-z,now -Wl,-S -o calltarget_fields_x86_64.so calltarget_fields_x86_64.c
 */
struct obj {
    long mode;
    long size;
    unsigned int flags;
    unsigned int count;
    void (*notify)(long);
    void (*release)(long, long);
    long opaque;
};

__attribute__((noinline)) void release_one(struct obj *o) {
    ((void (*)(long))o->release)(o->opaque + 1);
    o->count = 0;
}

__attribute__((noinline)) void release_two(struct obj *o, long p) {
    o->release(o->opaque + 1, p + 2);
    o->count = 0;
}

__attribute__((noinline)) void notify_one(struct obj *o) {
    o->notify(o->opaque + 3);
    o->count = 1;
}

__attribute__((noinline)) void notify_two(struct obj *o) {
    o->notify(o->opaque + 4);
    o->count = 2;
}

__attribute__((noinline)) int finish(struct obj *o) {
    if (o->count != 0)
        release_two(o, 3);
    return 7;
}
