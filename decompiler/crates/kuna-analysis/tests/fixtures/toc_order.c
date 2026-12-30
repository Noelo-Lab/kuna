/* `arm` stores the address of `expire`, which it reaches through the TOC
 * pointer, and `expire` calls `arm`. Build commands are in the fixtures README. */
struct timer {
    void (*run)(struct timer *);
    unsigned short left;
    unsigned char kind;
    long total;
};
__attribute__((visibility("default"))) void arm(struct timer *t, unsigned short left);
__attribute__((noinline)) void expire(struct timer *t) {
    t->total += t->left;
    if (t->kind) arm(t, t->left - 1);
    t->total++;
}
__attribute__((noinline)) void arm(struct timer *t, unsigned short left) {
    t->run = expire;
    t->left = left;
}
__attribute__((visibility("default"))) void start(struct timer *t) { arm(t, 10); }
