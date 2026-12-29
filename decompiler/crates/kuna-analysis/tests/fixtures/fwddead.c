/* A claimed tail call on a path the decompiler removes as unreachable. */
#define HID __attribute__((noinline, visibility("hidden")))
struct node { unsigned long key; unsigned int kind; unsigned int id; unsigned int flag; };
extern int touched;

HID _Bool same(struct node *base) { return base->flag == 1; }
HID _Bool idle(void) { return touched == 0; }
HID unsigned char uc(struct node *base) { return base->kind; }

/* dead_arm and dead_uc never take their branch, so only the jump to same is live.
   live_both takes either; live_uc takes either and its callees state different types. */
__asm__(
"	.text\n"
"	.globl dead_arm\n	.type dead_arm,%function\n"
"dead_arm:	mov w9, #0\n	cbnz w9, 1f\n	b same\n1:	b idle\n"
"	.size dead_arm,.-dead_arm\n"
"	.globl dead_uc\n	.type dead_uc,%function\n"
"dead_uc:	mov w9, #0\n	cbnz w9, 1f\n	b same\n1:	b uc\n"
"	.size dead_uc,.-dead_uc\n"
"	.globl live_both\n	.type live_both,%function\n"
"live_both:	cbnz w1, 1f\n	b same\n1:	b idle\n"
"	.size live_both,.-live_both\n"
"	.globl live_uc\n	.type live_uc,%function\n"
"live_uc:	cbnz w1, 1f\n	b same\n1:	b uc\n"
"	.size live_uc,.-live_uc\n");
