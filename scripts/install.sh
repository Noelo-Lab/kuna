#!/usr/bin/env bash

install_kuna() (
    set -euo pipefail

    fail() { printf 'kuna installer: %s\n' "$*" >&2; exit 1; }

    machine="$(uname -s)/$(uname -m)"
    case "$machine" in
        Linux/x86_64) platform=linux-x86_64-musl ;;
        Linux/aarch64|Linux/arm64) platform=linux-arm64-musl ;;
        Darwin/x86_64) platform=macos-x86_64 ;;
        Darwin/arm64) platform=macos-arm64 ;;
        *) fail "Unsupported platform: $machine." ;;
    esac

    repo=https://github.com/Noelo-Lab/kuna
    curl_args=(--fail --silent --show-error --location --proto '=https' --proto-redir '=https' --retry 3)
    release=$(curl "${curl_args[@]}" --head --output /dev/null --write-out '%{url_effective}' "$repo/releases/latest")
    tag=${release##*/}
    if [[ $release != "$repo/releases/tag/$tag" || ! $tag =~ ^v[0-9]+\.[0-9]+$ ]]; then
        fail "Could not resolve the latest Kuna release: $release"
    fi

    bin_dir="$HOME/.local/bin"
    target="$bin_dir/kuna"
    mkdir -p "$bin_dir"
    [[ ! -d $target ]] || fail "Expected a file at $target."
    work=$(mktemp -d "$bin_dir/.kuna-install.XXXXXXXX")
    trap 'rm -rf -- "$work"' EXIT

    package="kuna-$tag-$platform"
    printf 'Downloading Kuna %s for %s\n' "${tag#v}" "$platform"
    curl "${curl_args[@]}" --output "$work/$package.tar.gz" "$repo/releases/download/$tag/$package.tar.gz"
    tar -xzf "$work/$package.tar.gz" -C "$work" "$package/kuna"
    candidate="$work/$package/kuna"
    [[ -f $candidate && ! -L $candidate ]] || fail 'The archive did not contain the Kuna executable.'
    chmod 755 "$candidate"
    version=$("$candidate" --version)
    [[ $version == "kuna ${tag#v}" ]] || fail "Unexpected version: $version"
    mv -f "$candidate" "$target"

    printf 'Installed %s to %s\n' "$version" "$target"
    case ":$PATH:" in
        *":$bin_dir:"*) ;;
        *) printf 'Add %s to your PATH to run kuna by name.\n' "$bin_dir" ;;
    esac
)

install_kuna
