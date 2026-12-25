// Compiled with clang -O0: the definition takes its name from the declaration it links to.
void fill(int *values, int count);

struct Counter {
  int step;
  int add(int amount);
};

int Counter::add(int amount)
{
  int parts[4];
  int total = amount;
  fill(parts, 4);
  fill(&total, 1);
  return parts[amount & 3] + total * step;
}
