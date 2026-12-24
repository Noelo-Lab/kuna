int puts(const char *);
int printf(const char *, ...);
int strcmp(const char *, const char *);

#ifdef HANDS_ON
/* main reads neither argument: it only passes both on */
__attribute__((noinline)) int run(int argc, char **argv) {
  if (strcmp(argv[0], "x"))
    return argc;
  return puts(argv[1]);
}
int main(int argc, char **argv) {
  int r = run(argc, argv);
  printf("done %d\n", r);
  return 0;
}
#elif defined(TAKES_NOTHING)
/* argc is still in its register at a call that takes nothing */
__attribute__((noinline)) int hello(void) { return printf("hi\n"); }
int main(int argc, char **argv) {
  hello();
  puts(argv[1]);
  return 0;
}
#else
/* dyld's fourth argument */
int main(int argc, char **argv, char **envp, char **apple) {
  return printf("%s %s\n", argv[0], apple[0]);
}
#endif
