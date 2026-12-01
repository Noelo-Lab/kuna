/* Constant writes into the bytes a shifted record view types as one char
 * array: alone, beside another integer, as a string over two stores, an
 * integer beside a string chunk, and UTF-16 text in one store.
 *
 * x86_64-linux-gnu-gcc -O2 -fPIC -fno-optimize-sibling-calls -shared -nostdlib \
 *   -Wl,-z,max-page-size=0x1000,--build-id=none byte_store_runs.c -o byte_store_runs_x86_64.so
 * (and aarch64-linux-gnu-gcc for byte_store_runs_aarch64.so)
 *
 * Synthetic regression source, licensed with this repository (Apache-2.0).
 */
struct node { unsigned char preceding[24]; unsigned int word; unsigned int word2; char text[12]; };
extern void *get_mem(unsigned long size);

__attribute__((noinline)) struct node *alloc_node(void) { return get_mem(sizeof(struct node)); }

int put3(void) { struct node *n = alloc_node(); if (!n) return 1; n->word = 3; return 0; }
int put100(void) { struct node *n = alloc_node(); if (!n) return 1; n->word = 100; return 0; }
int put8000(void) { struct node *n = alloc_node(); if (!n) return 1; n->word = 0x8000; return 0; }
int put_fill(void) { struct node *n = alloc_node(); if (!n) return 1; n->word = -1; return 0; }
int put_pair(void) { struct node *n = alloc_node(); if (!n) return 1; n->word = 3; __asm__ volatile("" ::: "memory"); n->word2 = 5; return 0; }
int put_text(void) { struct node *n = alloc_node(); if (!n) return 1; __builtin_memcpy(n->text, "\x1b[31mERR", 9); return 0; }
int put_mixed(void) { struct node *n = alloc_node(); if (!n) return 1; n->word = 100; __builtin_memcpy(&n->word2, "abc", 4); return 0; }
int put_wide(void) { struct node *n = alloc_node(); if (!n) return 1; __builtin_memcpy(&n->word, "A\0B\0", 4); return 0; }
