struct S { char a : 7; char b : 2; char c; };
struct T { short a : 15; char b : 2; };
int get_b(struct S *p);
int get_tb(struct T *p);
