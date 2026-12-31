typedef unsigned long long word;

#define KEPT __attribute__((noinline))

KEPT word store_below(word a, word b)
{
    word v[2];
    v[0] = a + 1;
    v[1] = b + 2;
    *(&v[1] - (a < b)) = a * 9;
    return v[0] * 5 + v[1];
}

KEPT word load_below(word a, word b)
{
    word v[2];
    v[0] = a * 7;
    v[1] = b ^ 3;
    return *(&v[1] - (a < b)) + 1;
}

KEPT word store_between(word a, word b)
{
    word v[4];
    v[0] = a;
    v[1] = b;
    v[2] = a ^ b;
    v[3] = a + b;
    *(&v[2] - (a & 1) - (b & 1)) = 40;
    return v[0] + v[1] * 3 + v[2] * 5 + v[3] * 7;
}

KEPT word store_above(word a, word b)
{
    word v[2];
    v[0] = a + 1;
    v[1] = b + 2;
    *(&v[0] + (a < b)) = a * 9;
    return v[0] * 5 + v[1];
}

int main(void)
{
    word sum = 0;
    for (word a = 0; a < 50; a++)
        for (word b = 0; b < 50; b++)
            sum += store_below(a, b) + load_below(a, b) + store_between(a, b) + store_above(a, b);
    return sum == 0;
}
