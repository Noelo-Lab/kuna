/* kuna fixture: gcc -O2 loads an argument register once and keeps it across
   a call to a local function it knows never writes that register
   (-fipa-ra), so the value reaches the later call that reads it from before
   the earlier call.  Each k_* caller does it with one, two or three
   arguments, across a leaf that writes memory directly (note), one that
   stores (scrub), one that writes no memory at all (tally), one that calls
   another function (note_twice), and before a reader whose first
   instructions read the register and whose body is too long to read whole
   (drop).  k_own carries its own incoming ESI across note_twice.  Controls:
   spoil writes ESI through the function it calls, so its caller loads ESI
   again; vsum is variadic.
   Built with Ubuntu 22.04's gcc 11.4:
     gcc -O2 -o argkeep_gcc_O2_x86_64 argkeep.c */
int sink;
int sink2;
int slots[8];

__attribute__((noinline)) void note(int v) { sink += v; }

__attribute__((noinline)) int tally(int v) { return (v & 7) * 5 + 3; }

__attribute__((noinline)) void note_twice(int v) { note(v); note(v + 1); }

__attribute__((noinline)) void scrub(int v) { slots[v & 7] = 0; }

__attribute__((noinline)) int take1(int a) { return a * 7 + sink; }

__attribute__((noinline)) int take2(int a, int b) { return a * 7 + b * 3 + sink; }

__attribute__((noinline)) int take3(int a, int b, int c) { return a * 7 + b * 3 + c + sink; }

__attribute__((noinline)) int pick(int a, int b) { return a > 3 ? b : a; }

__attribute__((noinline)) void spoil(int v) { sink2 = take2(v, v + 1); }

__attribute__((noinline)) void big(int v, int w)
{
    slots[0] = slots[0] * 3 + (v ^ 1) + w;
    slots[1] = slots[1] * 5 + (v ^ 2) + w;
    slots[2] = slots[2] * 7 + (v ^ 3) + w;
    slots[3] = slots[3] * 9 + (v ^ 4) + w;
    slots[4] = slots[4] * 11 + (v ^ 5) + w;
    slots[5] = slots[5] * 13 + (v ^ 6) + w;
    slots[6] = slots[6] * 15 + (v ^ 7) + w;
    slots[7] = slots[7] * 17 + (v ^ 8) + w;
    slots[0] = slots[0] * 19 + (v ^ 9) + w;
    slots[1] = slots[1] * 21 + (v ^ 10) + w;
    slots[2] = slots[2] * 23 + (v ^ 11) + w;
    slots[3] = slots[3] * 25 + (v ^ 12) + w;
    slots[4] = slots[4] * 27 + (v ^ 13) + w;
    slots[5] = slots[5] * 29 + (v ^ 14) + w;
    slots[6] = slots[6] * 31 + (v ^ 15) + w;
    slots[7] = slots[7] * 33 + (v ^ 16) + w;
    slots[0] = slots[0] * 35 + (v ^ 17) + w;
    slots[1] = slots[1] * 37 + (v ^ 18) + w;
    slots[2] = slots[2] * 39 + (v ^ 19) + w;
    slots[3] = slots[3] * 41 + (v ^ 20) + w;
    slots[4] = slots[4] * 43 + (v ^ 21) + w;
    slots[5] = slots[5] * 45 + (v ^ 22) + w;
    slots[6] = slots[6] * 47 + (v ^ 23) + w;
    slots[7] = slots[7] * 49 + (v ^ 24) + w;
    slots[0] = slots[0] * 51 + (v ^ 25) + w;
    slots[1] = slots[1] * 53 + (v ^ 26) + w;
    slots[2] = slots[2] * 55 + (v ^ 27) + w;
    slots[3] = slots[3] * 57 + (v ^ 28) + w;
    slots[4] = slots[4] * 59 + (v ^ 29) + w;
    slots[5] = slots[5] * 61 + (v ^ 30) + w;
    slots[6] = slots[6] * 63 + (v ^ 31) + w;
    slots[7] = slots[7] * 65 + (v ^ 32) + w;
    slots[0] = slots[0] * 67 + (v ^ 33) + w;
    slots[1] = slots[1] * 69 + (v ^ 34) + w;
    slots[2] = slots[2] * 71 + (v ^ 35) + w;
    slots[3] = slots[3] * 73 + (v ^ 36) + w;
    slots[4] = slots[4] * 75 + (v ^ 37) + w;
    slots[5] = slots[5] * 77 + (v ^ 38) + w;
    slots[6] = slots[6] * 79 + (v ^ 39) + w;
    slots[7] = slots[7] * 81 + (v ^ 40) + w;
    slots[0] = slots[0] * 83 + (v ^ 41) + w;
    slots[1] = slots[1] * 85 + (v ^ 42) + w;
    slots[2] = slots[2] * 87 + (v ^ 43) + w;
    slots[3] = slots[3] * 89 + (v ^ 44) + w;
    slots[4] = slots[4] * 91 + (v ^ 45) + w;
    slots[5] = slots[5] * 93 + (v ^ 46) + w;
    slots[6] = slots[6] * 95 + (v ^ 47) + w;
    slots[7] = slots[7] * 97 + (v ^ 48) + w;
    slots[0] = slots[0] * 99 + (v ^ 49) + w;
    slots[1] = slots[1] * 101 + (v ^ 50) + w;
    slots[2] = slots[2] * 103 + (v ^ 51) + w;
    slots[3] = slots[3] * 105 + (v ^ 52) + w;
    slots[4] = slots[4] * 107 + (v ^ 53) + w;
    slots[5] = slots[5] * 109 + (v ^ 54) + w;
    slots[6] = slots[6] * 111 + (v ^ 55) + w;
    slots[7] = slots[7] * 113 + (v ^ 56) + w;
    slots[0] = slots[0] * 115 + (v ^ 57) + w;
    slots[1] = slots[1] * 117 + (v ^ 58) + w;
    slots[2] = slots[2] * 119 + (v ^ 59) + w;
    slots[3] = slots[3] * 121 + (v ^ 60) + w;
    slots[4] = slots[4] * 123 + (v ^ 61) + w;
    slots[5] = slots[5] * 125 + (v ^ 62) + w;
    slots[6] = slots[6] * 127 + (v ^ 63) + w;
    slots[7] = slots[7] * 129 + (v ^ 64) + w;
    slots[0] = slots[0] * 131 + (v ^ 65) + w;
    slots[1] = slots[1] * 133 + (v ^ 66) + w;
    slots[2] = slots[2] * 135 + (v ^ 67) + w;
    slots[3] = slots[3] * 137 + (v ^ 68) + w;
    slots[4] = slots[4] * 139 + (v ^ 69) + w;
    slots[5] = slots[5] * 141 + (v ^ 70) + w;
}

__attribute__((noinline)) void drop(int v, int w) { if (v) big(v, w); }

__attribute__((noinline)) int vsum(int n, ...)
{
    __builtin_va_list ap;
    __builtin_va_start(ap, n);
    int s = 0;
    for (int i = 0; i < n; i++)
        s += __builtin_va_arg(ap, int);
    __builtin_va_end(ap);
    return s;
}

int k_one(int *p) { int x = *p; note(x); return take1(x); }

int k_two(int *p) { int x = *p; note_twice(x); return take2(x, 5); }

int k_three(int *p) { int x = *p; int t = tally(x); return take3(x, 7, 9) + t; }

int k_store(int *p) { int x = p[1]; scrub(x); return take3(x, 7, 9); }

int k_some(int *p) { int x = *p; note(x); return pick(x, 11); }

int k_drop(int *p) { int x = *p; note(x); drop(x, 13); return sink; }

int k_own(int *p, int y) { int x = *p; note_twice(y); return take2(x, y); }

int k_spoil(int *p) { int x = *p; spoil(x); return take2(x, 5); }

int k_var(int *p) { int x = *p & 3; note(x); return vsum(x, 4, 5, 6); }

#ifndef ARGKEEP_NO_MAIN
int main(int argc, char **argv)
{
    int v[2] = {argc, argc + 1};
    (void)argv;
    return k_one(v) + k_two(v) + k_three(v) + k_store(v) + k_some(v) + k_drop(v) + k_own(v, argc) + k_spoil(v) + k_var(v);
}
#endif
