extern int first, second, third, fourth, fifth, sixth;
__attribute__((noinline)) static int choose(unsigned key) {
    switch (key) {
    case 0: return first;
    case 1: return second;
    case 2: return third;
    case 3: return fourth;
    case 4: return fifth;
    case 5: return sixth;
    default: return -1;
    }
}
int run(unsigned key) { return choose(key) + 1; }
