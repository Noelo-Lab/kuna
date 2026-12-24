/* machomain fixture: a stripped C executable whose `main` reads all three of
 * the C runtime's arguments, so the convention's declaration names `envp` too. */
#include <stdio.h>

int main(int argc, char **argv, char **envp) {
    puts(argv[argc - 1]);
    puts(envp[0]);
    return argc;
}
