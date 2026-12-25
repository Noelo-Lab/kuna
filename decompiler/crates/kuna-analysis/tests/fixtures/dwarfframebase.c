/* The variables of these functions are located from the function's frame base: the
   frame pointer, the stack pointer, or the call frame address plus a constant.
   The commands are in README.md. */
void fill(int *values, int count);
int many(int a, int b, int c, int d, int e, int f, int g, int h);

int pick(int first, long second)
{
  int third[4];
  int fourth = first;
  fill(third, 4);
  fill(&fourth, 1);
  return third[second & 3] + fourth;
}

int spread(int count)
{
  int only[2];
  int other = count;
  fill(only, 2);
  fill(&other, 1);
  return many(1, 2, 3, 4, 5, 6, only[0], other);
}

int leaf(int first, long second)
{
  volatile int third = first;
  volatile long fourth = second;
  return third + (int)fourth;
}

int late(int count)
{
  int kept[8];
  if (count > 3)
    return count;
  fill(kept, count);
  return kept[count & 7];
}
