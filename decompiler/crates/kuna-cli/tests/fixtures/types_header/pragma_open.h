/* Records whose layout GCC and Clang read differently, or that a pack sets
   only through a continued line. Each is rejected with the reason. */
#define PACKVAL 1
#pragma pack(push, PACKVAL)
struct MacroPacked { char a; int b; };
#pragma pack(pop)
#pragma pack(push, 2, nm)
struct ValueFirst { char a; int b; };
#pragma pack(pop)
#pragma pack(push, \
  4)
struct Bits { char a; int b : 30; char c; };
#pragma pack(pop)
struct After { char a; int b; };
