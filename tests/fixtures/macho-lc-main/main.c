/* machomain fixtures: the LC_MAIN entry of a stripped C executable. `other`
 * is the entry of the image linked with `-e _other`. */
int other(int argc) {
    return argc + 7;
}

int main(int argc, char **argv) {
    (void)argv;
    return other(argc) * 3;
}
