/* main reads argv and not argc; built with -DENVP it reads argc and envp and
   not argv. Neither is the first arguments only. */
int puts(const char *);
#ifdef ENVP
int main(int argc, char **argv, char **envp) {
    while (*envp) puts(*envp++);
    return argc;
}
#else
int main(int argc, char **argv) {
    puts(argv[1]);
    return 0;
}
#endif
