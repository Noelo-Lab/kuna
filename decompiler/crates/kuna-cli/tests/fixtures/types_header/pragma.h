/* Records a #pragma pack and a zero-length array lay out. */
#pragma pack(push, 1)
struct Hdr { unsigned char kind; unsigned int len; unsigned short port; };
#pragma pack(push, 2)
struct Pair { char a; int b; };
#pragma pack(pop)
#pragma pack(pop)
struct Msg { int n; char data[0]; };
unsigned hdr_port(struct Hdr *h);
unsigned pair_b(struct Pair *p);
char msg_byte(struct Msg *m, long i);
