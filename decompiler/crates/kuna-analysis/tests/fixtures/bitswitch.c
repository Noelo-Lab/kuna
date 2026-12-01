/* kuna `loweredswitch auto` bit-test fixture: switches whose cases share a few
   bodies, which gcc -O0 lowers to a range check on `x - min` and a test of one
   bit of a constant mask per body.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O0 -o bitswitch_gcc_O0_x86_64 bitswitch.c  */
#include <stdio.h>

int hits;

int one_mask(int t)
{
    switch (t) {
    case 2: case 6: case 10: case 11:
        return 1;
    }
    return 0;
}

int two_masks(int x)
{
    switch (x) {
    case 1: case 3: case 5: case 7:
        return 10;
    case 2: case 4: case 6: case 8:
        return 20;
    default:
        return 30;
    }
}

int offset_char(unsigned char c)
{
    switch (c) {
    case 'a': case 'e': case 'i': case 'o': case 'u':
        return 1;
    case 'b': case 'c': case 'd':
        return 2;
    }
    return 0;
}

int three_masks(int x)
{
    switch (x) {
    case 100: case 103: case 109: case 140:
        return 1;
    case 101: case 105: case 120: case 130:
        return 2;
    case 102: case 110: case 125: case 150:
        return 3;
    }
    return 0;
}

void counted(int x)
{
    switch (x) {
    case 40: case 41: case 47: case 60:
        hits += 1;
        break;
    case 42: case 50: case 55: case 99:
        hits += 100;
        break;
    default:
        hits -= 1;
    }
}

#ifndef BITSWITCH_NO_MAIN
int main(int argc, char **argv)
{
    (void)argv;
    counted(argc);
    printf("%d %d %d %d %d\n", one_mask(argc), two_masks(argc), offset_char((unsigned char)argc),
           three_masks(argc), hits);
    return 0;
}
#endif
