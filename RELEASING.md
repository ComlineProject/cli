# Releasing & cross-repo workflow

`comline` (this repo) is the CLI. It depends on **`comline-core`**
(`ComlineProject/core`), which is currently consumed as a **git dependency**
pinned to an exact commit in [`Cargo.toml`](Cargo.toml):

```toml
comline-core = { git = "https://github.com/ComlineProject/core", rev = "<sha>" }
```

Branching model is GitHub Flow: short-lived feature branches → PR → CI → `main`.
Releases are **tags** cut from `main`, not long-lived branches. There is no
`develop`/staging branch.

## Local development loop

Per-developer config lives in a **gitignored** `.cargo/config.toml`:

- `[build] target-dir` — required here (the checkout is on a `noexec` mount, so
  cargo can't run build scripts from `./target`).
- An optional `[patch."https://github.com/ComlineProject/core"]` pointing at a
  local `core` checkout. **Uncomment it** to test `comline-core` changes before
  they are pushed; **re-comment it** to build against the pinned `rev` (what CI
  and releases use). The committed `Cargo.toml` never carries a patch.

`Cargo.lock` **is committed** (this is a binary): CI and `cargo install` build
the exact versions that ship.

## Landing a `comline-core` change the CLI needs

1. **core**: feature branch → PR against `ComlineProject/core` → CI green → merge
   to `master`. Note the merge commit SHA.
2. **cli**: bump the `rev` in `Cargo.toml` to that SHA, then
   `cargo update -p comline-core`.
3. **cli**: `cargo test`, `cargo clippy --all-targets -- -D warnings`,
   `cargo fmt --check`.
4. **cli**: commit `Cargo.toml` **and** `Cargo.lock` together → PR → merge.

(While iterating, step 2–3 happen against the local `[patch]` first; the `rev`
bump is the last step once the core PR has merged.)

## Cutting a CLI release (once `comline-core` is on crates.io)

1. **core**: bump `version` in `core/core/Cargo.toml`, `cargo publish -p comline-core`,
   tag `core-vX.Y.Z`.
2. **cli**: change the dependency from git to a version —
   `comline-core = "X.Y"` — and drop the git NOTE comment. `cargo update`,
   re-run the full check suite.
3. **cli**: bump `version` in `Cargo.toml`, commit `Cargo.toml` + `Cargo.lock`.
4. **cli**: `cargo publish` (a clean `cargo package` first to sanity-check the
   file list), then tag `vX.Y.Z` on the release commit and push the tag.

Pushing the tag `vX.Y.Z` also runs `.github/workflows/release.yml`: it checks
the tag against the `Cargo.toml` version, builds `comline` for the supported
targets, attests the archives, and creates a **draft** GitHub Release holding
`comline-<target>.tar.gz` (`.zip` on Windows) and `SHA256SUMS`. Review the
draft and publish it by hand; `cargo binstall` reads those assets (see
`[package.metadata.binstall]` in `Cargo.toml`).

### Checksums

SHA-256, at three levels:

| File | Covers | Check with |
|---|---|---|
| `<archive>.sha256`, beside each archive | that archive | `sha256sum -c comline-<target>.tar.gz.sha256` |
| `SHA256SUMS`, in the release | every archive | `sha256sum --ignore-missing -c SHA256SUMS` |
| `SHA256SUMS`, inside each archive | each file in it, the binary or the symbols included | `sha256sum -c SHA256SUMS`, in the extracted directory |

macOS has `shasum -a 256 -c` instead. A checksum shows a file arrived whole. Who
built it is what the attestation shows:
`gh attestation verify <archive> --repo ComlineProject/cli`.

### Debug symbols

The released binaries are stripped. Each target's symbols are in the same release,
as `comline-<target>-symbols.tar.gz` (`.zip` on Windows), and only fit the binary
built with them. Put the file beside `comline` to get functions and lines in a
backtrace (`RUST_BACKTRACE=1`) or a debugger:

| Platform | File |
|---|---|
| Linux | `comline.debug` |
| macOS | `comline.dSYM` |
| Windows | `comline.pdb` |

`comline --version` prints the commit the lines refer to. To build the same thing
locally, use `cargo build --profile dist`, which keeps the symbols in the binary.
`cargo install` uses the `release` profile, which has none.

Until then, "release" just means `main` is green and
`cargo install --path .` works.

## Pre-publish checklist (crates.io)

- [ ] `comline-core` is published to crates.io (blocks everything below).
- [ ] `Cargo.toml`: dependency is a version, not a git URL.
- [ ] `Cargo.toml`: `version`, `description`, `repository`, `license-file`,
      `keywords`, `categories`, `readme` all correct.
- [ ] `cargo package --list` contains no stray files (fixtures, local configs).
- [ ] `cargo test` / `clippy -D warnings` / `fmt --check` green on `main`.
- [ ] Tag `vX.Y.Z` pushed.
