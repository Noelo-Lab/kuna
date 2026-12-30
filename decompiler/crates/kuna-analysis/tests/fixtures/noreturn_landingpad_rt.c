/* The C++ runtime entry points noreturn_landingpad_x86_64.cpp calls, as stubs:
   the fixture is read, never run. */
static char exception_slot[64];
const void *_ZTIi[2];

void *__cxa_allocate_exception(unsigned long size) { (void)size; return exception_slot; }
void __cxa_throw(void *object, void *type, void (*destroy)(void *)) {
    (void)object; (void)type; (void)destroy;
    for (;;) __asm__ volatile("hlt");
}
void *__cxa_begin_catch(void *object) { return object; }
void __cxa_end_catch(void) {}
void _Unwind_Resume(void *object) { (void)object; for (;;) __asm__ volatile("hlt"); }
int __gxx_personality_v0(void) { return 0; }

int use_caught(int code);
int use_caught_self(int code);
void guarded(int *count, int code);
void self_guarded(int *count, int code);
static int counter;

void _start(void) {
    counter += use_caught(1) + use_caught_self(2);
    if (counter == 4)
        guarded(&counter, 3);
    self_guarded(&counter, 4);
}
