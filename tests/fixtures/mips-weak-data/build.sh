#!/bin/sh
set -eu
: "${CC:?set CC to a Clang with the MIPS target}"
: "${TMPDIR:?set TMPDIR to a writable scratch directory}"
cd "$(dirname "$0")"
for abi in o32 n32 64; do
    for endian in be le; do
        case "$endian" in
            be) target=mips64-linux-gnu ;;
            le) target=mips64el-linux-gnu ;;
        esac
        arch=mips64r2
        if [ "$abi" = o32 ]; then
            arch=mips32r2
            case "$endian" in be) target=mips-linux-gnu ;; le) target=mipsel-linux-gnu ;; esac
        fi
        "$CC" --target="$target" -march="$arch" -mabi="$abi" -msoft-float \
            -fPIC -O2 -fno-ident -c slots.c -o "slots-$abi-$endian.o"
    done
done
