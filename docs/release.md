# Versioning & binary releases

How kuna versions itself and how the binary release CI
(`.github/workflows/release.yml`) turns a day's work on `main` into a tagged
GitHub Release.

## The version scheme: MAJOR.MINOR

kuna versions are **two components only** — `MAJOR.MINOR` (e.g. `0.14`,
`1.3`). There is no patch component.

| Component | Where it lives | Who/what changes it |
|---|---|---|
| **MAJOR** | The top-level `VERSION` file (a single integer). | A maintainer, by editing the file in a PR. `.github/CODEOWNERS` routes any `VERSION` change to maintainer review (enforced once branch protection on `main` requires code-owner review). |
| **MINOR** | Not stored — **derived** from the release tags: a commit tagged `vMAJOR.N` is `MAJOR.N`; any other commit is one past the highest `vMAJOR.*` tag. | Each release, automatically. No bot commits, no push-backs: the release's own tag *is* the bump. |

Consequences worth knowing:

- **Each release bumps the minor by exactly 1**, however many commits it
  batches — a night that merged eight PRs still goes `v1.979` → `v1.980`.
  (Until 2026-10 the minor was the commit count since `VERSION` changed, which
  jumped it by a whole day's merges; `v1.978` is the last release cut that way,
  and the count continues from it.)
- The first release after a `VERSION` edit is `MAJOR.0` — bumping the major
  resets the minor.
- An untagged commit reports the version the *next* release would take, so
  between releases every commit on `main` shares one number; a dev build is
  identified by its commit hash, not its version.

Compute it locally:

```bash
make version          # or: bash scripts/version.sh
```

The script needs the release tags (the minor is read from them) and errors out
on shallow clones; in a clone without the tags it reports the wrong minor, so
`git fetch --tags` first.

## What `kuna --version` reports

Release CI exports `KUNA_VERSION=<MAJOR.MINOR>` while building; `kuna-cli`
bakes it in via `option_env!` and `kuna --version` prints exactly that (Cargo's
own package version must stay three-part semver, so it is not used for
releases). Dev builds without the env var fall back to the workspace Cargo
version.

## The release workflow

### When it runs

**One release a night, batching the day's merges** — not one per push. Three
triggers:

| Trigger | When | Why |
|---|---|---|
| `schedule` | 06:00 UTC daily (~02:00 America/New_York) | The normal path. Whatever landed that day ships together. |
| `push` to `main`, `paths: [VERSION]` | A MAJOR bump lands | A major is an intentional milestone; it should not wait for the night. |
| `workflow_dispatch` | On demand, Actions tab | Cut a release now, or re-run a failed one. With the `dry_run` input, build and check everything and publish nothing. |

There is deliberately **no "has anything changed?" guard**, because the version
scheme already is one: a commit that already carries a release tag reports that
tag's version, so a nightly run on an unchanged `main` recomputes the same
`MAJOR.MINOR`, the `version` job finds that tag already published, and every
downstream job skips. A quiet day costs one
~30-second job and publishes nothing.

Before this, every push to `main` released: one busy day produced **18 releases
and 18 tags**.

A change to the workflow itself is tried before it merges with a dry run from
its branch: every job but **release** runs, the archives and the extension zip
are left as workflow artifacts, and no tag or release is created.

```bash
gh workflow run release.yml --ref <branch> -f dry_run=true
```

### The jobs

1. **version** — computes `MAJOR.MINOR` from a full checkout (history and
   tags) and skips the whole run if tag `vMAJOR.MINOR` already exists (the
   no-op guard above). A failed run creates no tag — the tag is the last thing
   published — so re-running it recomputes the same version.
2. **specs** — compiles every `.slaspec` → `.sla` once on Linux and packages
   the whole `specs/` tree as `kuna-v<ver>-specs.tar.gz`. `.sla` files are
   platform-independent, so one tree serves every OS: each **build** row
   embeds it, and it also ships as an asset (for `KUNA_SPECS`, and the
   nightly's speed baseline).
3. **build** (matrix, after **specs**) — lays the compiled tree over the
   checkout's `specs/`, then `cargo build --release` of `kuna-cli`,
   `kuna-bsim-server`, and `kuna-ghidra`. The offline CLI and the server embed
   specs in separate Cargo invocations. Only the server includes the ProgramDB
   reader. Targets:
   - Linux `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` (native,
     on the `ubuntu-24.04-arm` runner)
   - Linux `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` —
     fully static builds without glibc. The server's TLS provider uses a musl C
     compiler. The static CLI decompiles about a fifth slower than the glibc
     version, so both kinds ship.
   - macOS `aarch64-apple-darwin` and `x86_64-apple-darwin` (the latter
     cross-compiled on the arm64 runner)
   - Windows `x86_64-pc-windows-msvc`
   Each archive (`kuna-v<ver>-<os-arch>.tar.gz`, `.zip` on Windows) contains
   `kuna`, `kuna-bsim-server`, `LICENSE`, and `NOTICE`. Both binaries include
   SLEIGH specs and need no Java runtime. `kuna` includes the decompiler
   console (`decomp_dbg`) and SLEIGH compiler (`slacomp`) as hidden subcommands.
   Smoke tests check the version and standalone decompilation. A separate
   `bsim-network` build checks the embedded client/server round trip and is not
   part of the default archive. (`decomp_test_dbg` is not shipped — the
   datatest harness only makes sense inside the repo.) The `kuna_ghidra`
   binaries are not in the archives: each row uploads its binary as a
   `ghidra-bin-<platform>` workflow artifact for the **ghidra-ext** job.
   The cross-built macOS x86_64 artifact skips runtime smoke tests.
4. **ghidra-ext** — packages the ready-to-install KunaDecompiler Ghidra
   extension, `kuna-v<ver>-KunaDecompiler-ghidra_<ghidra-version>.zip`. It
   downloads the pinned Ghidra release (version *and* full asset URL are
   pinned in the workflow's `env`, since the asset filename embeds a build
   date; the zip is cached with `actions/cache` under a key derived from the
   asset filename, so bumping the URL always invalidates it), stages the seven
   `ghidra-bin-*` binaries into the extension's `os/<platform>/` dirs
   (restoring the exec bits that artifact upload drops), and runs Ghidra's own
   `support/buildExtension.gradle` via the runner's preinstalled Gradle under
   Java 21. Each Linux directory gets two: the glibc row's `kuna_ghidra`, and
   the musl row's as `kuna_ghidra_static`, which the plugin spawns where
   `kuna_ghidra` does not start — a glibc build needs a glibc at least as new
   as the runner's, so alone it fails on Ubuntu 20.04, Debian 11, RHEL 8,
   Alpine and NixOS. The job asserts with `zipinfo` that every `os/` binary is
   in the zip and the six unix ones carry mode 0755 — Ghidra's extension
   installer re-applies exactly those bits at install time — and with
   `readelf` that the two static ones have no interpreter and no needed
   library. (Gradle 9
   normalizes archive entry modes for reproducibility, which would strip the
   exec bits; the extension's `build.gradle` pins 0755 on the `kuna_ghidra`
   entries explicitly, so the zip is correct under both Gradle 8 and 9.)
   The zip is fully self-contained (`kuna_ghidra` needs no `.sla` files —
   specs arrive over the wire), so it installs airgapped; it is version-locked
   to the pinned Ghidra release, other 12.x installs go through the
   installer's "Install Anyway" dialog. See
   `integrations/ghidra/KunaDecompiler/README.md` for the install steps.
5. **release** — `gh release create v<ver>` with all assets, tagging the built
   commit. This is what creates the git tag; no tags are pushed from anywhere
   else. (It downloads only `kuna-*` artifacts — the `ghidra-bin-*` binaries
   are inter-job plumbing, not assets.)

## Using a released binary

`kuna` is the only file a release needs. It runs its own decompiler console
and SLEIGH compiler, and carries the compiled SLEIGH tree, which it unpacks
once — on first use, under a name derived from the tree's contents — into the
per-user cache directory (`%LOCALAPPDATA%\kuna` on Windows,
`~/Library/Caches/kuna` on macOS, `$XDG_CACHE_HOME/kuna` or `~/.cache/kuna`
elsewhere, and the system temp directory when none of those is writable):

```bash
tar xzf kuna-v<ver>-linux-x86_64.tar.gz
./kuna-v<ver>-linux-x86_64/kuna decompile ./a.out main
```

`KUNA_SPECS` still overrides the built-in tree (for example with the
`kuna-v<ver>-specs.tar.gz` asset, or a tree of your own); the full list of
overrides is in `docs/cli.md`. A release whose specs did not change reuses
the tree already unpacked. Old trees are never removed automatically; deleting
the cache directory is always safe, and the next run unpacks again.

(Inside a repo checkout none of this applies — a plain `cargo build` carries no
specs, and they are found from the repo root. `make specs` then
`cargo build --release -p kuna-cli --features embed-specs` builds the
self-contained binary locally.)

The `kuna-v<ver>-KunaDecompiler-ghidra_<ghidra-version>.zip` asset is not an
archive to extract — install it from inside Ghidra (**File → Install
Extensions… → `+`**); see `integrations/ghidra/KunaDecompiler/README.md`.
