/* Fixture for the bionic AArch64 libctypes overlay
 * (tests.rs::bionic_aarch64_family_and_resolution).
 *
 * The test only needs a real AArch64 Android shared object carrying the two
 * bionic markers the family detector keys on: the `.note.android.ident`
 * section and a `.dynstr` that names `libc.so` (plus the split `libdl.so`).
 * The trivial function is only there to make it a valid linked object; the
 * layout assertions live in the Rust witness tests, not in this code.
 *
 * Reproduce with the Android NDK (verified with NDK 28.2.13676358):
 *
 *   $NDK/toolchains/llvm/prebuilt/darwin-x86_64/bin/aarch64-linux-android24-clang \
 *       --target=aarch64-linux-android24 -O2 -fPIC -shared \
 *       libctypes_bionic_arm64.c -o libctypes_bionic_arm64.so
 *
 * The committed `.so` was built from this same one-function source (the
 * original scratch file was named bionic_probe.c). No `-g`, on purpose.
 */

int libctypes_bionic_probe(int x) {
    return x + 1;
}
