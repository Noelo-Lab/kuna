extern unsigned int optional_word __attribute__((weak));
extern unsigned int optional_address __attribute__((weak));
extern unsigned int required_word;
extern unsigned int optional_function(void) __attribute__((weak));
__asm__(".type optional_word,@object");
unsigned int defined_word = 7;

unsigned int *take_address(void) { return &optional_address; }
unsigned int read_optional(void) { return optional_word; }
void write_optional(unsigned int value) { optional_word = value; }
unsigned int guarded(void) { return &optional_word ? optional_word : 19; }
unsigned int controls(void) { return defined_word + required_word; }
unsigned int call_optional(void) { return optional_function ? optional_function() : 31; }

unsigned int read_byte(void) { return *(volatile unsigned char *)&optional_word; }
unsigned int store_and_read(unsigned int x) {
    volatile unsigned int *p = &optional_word;
    *p = x;
    return *p;
}

/* The defined symbol owns this spelling even when the other import is present. */
unsigned int ptr_shadow = 11;
extern unsigned int shadow __attribute__((weak));
unsigned int *address_with_collision(void) { return &shadow; }

/* This relocation alone allocates a nullable word outside the GOT. */
#if __SIZEOF_POINTER__ == 8
#define PTR ".dword "
#else
#define PTR ".word "
#endif
__asm__(".pushsection .rodata,\"a\",@progbits\n"
        ".globl offset_pointer\n"
        ".weak optional_bytes\n"
        ".type offset_pointer,@object\n"
        "offset_pointer: " PTR "optional_bytes+3\n"
        ".size offset_pointer,.-offset_pointer\n"
        ".popsection");
extern unsigned char *const offset_pointer;
unsigned char *take_offset(void) { return offset_pointer; }
