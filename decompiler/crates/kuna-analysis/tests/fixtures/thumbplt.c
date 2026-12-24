/* A Thumb function cannot tail-call an ARM-mode PLT stub with `b.w`, so GNU ld
   puts a four-byte Thumb entry (`bx pc; b .`) in front of the stub and sends
   the branch there. `ext_one` and `chk_one` tail-call through it, `ext_two`
   calls the stub itself with `blx`. `chk` is defined here with default
   visibility, so its calls go through the PLT too. */
extern unsigned int ext(void *p, unsigned int k, unsigned int id);
unsigned int ext_one(void *p, unsigned int id) { return ext(p, 1, id); }
unsigned int ext_two(void *p, unsigned int id) { return ext(p, 2, id) + 1; }
unsigned int chk(void *p, unsigned int k, unsigned int id) { return p ? k + id : 0; }
unsigned int chk_one(void *p, unsigned int id) { return chk(p, 1, id); }
