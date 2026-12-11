# bitfield_layout

Getters over structs with bitfields, for `bitfield_layout_cli.rs`. Each object is
built with clang 14 from the `.c` file beside it:

```sh
clang -target arm64-apple-macos11 -O2 -c apple.c -o apple_arm64_macos.o
clang -target aarch64-linux-gnu -O2 -c apple.c -o apple_aarch64_linux.o
clang -target armv7-apple-ios9 -O2 -c apcs.c -o apcs_armv7_ios.o
```
