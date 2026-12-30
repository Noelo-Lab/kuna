/* Defines what gotslot.c imports, for the builds that must be linked against
 * a definition (a position-dependent executable). Not itself a fixture. */
unsigned shared_count;
int shared_step(int x) { return x + 1; }
