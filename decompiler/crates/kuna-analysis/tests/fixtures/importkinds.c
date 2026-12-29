/* What an undefined dynamic symbol's name may select: `counted` is a data
 * import; `stepped` is a function, called through the PLT and with its
 * address taken through a GOT word; under -DVERSIONED `value` names two
 * imports, one per symbol version. Build commands are in the fixtures README. */
extern volatile int counted;
extern int stepped(int);
int read_counted(void) { return counted; }
int call_stepped(int x) { return stepped(x); }
int (*address_of_stepped(void))(int) { return stepped; }
#ifdef VERSIONED
extern volatile int old_value, new_value;
__asm__(".symver old_value,value@V1");
__asm__(".symver new_value,value@V2");
int read_values(void) { return old_value + new_value; }
#endif
