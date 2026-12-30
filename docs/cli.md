# comline CLI guide

`comline` is the command-line interface to [Comline](https://github.com/ComlineProject).
It drives the everyday workflow around Comline schemas: scaffold a package,
validate it, freeze immutable versions, compare versions, and generate code — all
on top of `comline-core`.

This is the long-form reference. For a two-minute tour see the
[README](../README.md).

- [Overview](#overview)
- [Installation](#installation)
- [Package layout](#package-layout)
- [Versioning model](#versioning-model)
- [Commands](#commands)
  - [`package`](#comline-package): [`new`](#comline-package-new), [`init`](#comline-package-init), [`check`](#comline-package-check), [`build`](#comline-package-build), [`release`](#comline-package-release)
  - [`config`](#comline-config): [`init`](#comline-config-init), [`show`](#comline-config-show), [`check`](#comline-config-check)
  - [`deps add`](#comline-deps-add)
  - [`deps pin`](#comline-deps-pin)
  - [`deps list`](#comline-deps-list)
  - [`deps remove`](#comline-deps-remove)
  - [`fmt`](#comline-fmt)
  - [`store`](#comline-store)
    - [`store diff`](#comline-store-diff)
  - [`generation`](#comline-generation)
    - [`generation clean`](#comline-generation-clean)
    - [`generation pin`](#comline-generation-pin)
  - [`doc`](#comline-doc)
  - [`inspect`](#comline-inspect)
  - [`conformance`](#comline-conformance)
  - [`trace run`](#comline-trace-run)
  - [`trace watch`](#comline-trace-watch)
  - [`trace serve`](#comline-trace-serve)
  - [`trace dashboard`](#comline-trace-dashboard)
  - [`completions`](#comline-completions)
- [Global flags](#global-flags)
- [Output and exit codes](#output-and-exit-codes)
- [Watch mode](#watch-mode)
- [Shell completions and man pages](#shell-completions-and-man-pages)
- [Editor and pre-commit integration](#editor-and-pre-commit-integration)

## Overview

A Comline package is a directory with a manifest (`config.idp`) and one
or more schema files (`src/**/*.ids`), optionally a `comline.toml` for
code-generation output. Running a command takes those inputs through:

**parse → resolve imports → validate → (freeze into `.comline/`) → (generate code)**

`check` stops after validation. `build` adds the freeze step and records a new
version. `generation` stops after validation too — it does **not** freeze — and
writes generated code per `comline.toml`. `diff` reads two already-frozen
versions and reports what changed between them.

## Installation

`comline` is not published to crates.io yet. Build it from source:

```bash
git clone https://github.com/ComlineProject/cli
cd cli
cargo install --path .
```

This installs the `comline` binary into `~/.cargo/bin`. Man pages and shell
completions are generated during the build — see
[Shell completions and man pages](#shell-completions-and-man-pages).

## Package layout

`comline package new my-api` creates:

```
my-api/
├── config.idp        # package manifest: name, spec version, code_generation targets
├── comline.toml      # where `generation` writes code and how (all-commented by default)
├── src/
│   └── main.ids      # a sample enum + struct to build on
└── .gitignore        # ignores what `store migrate`/`reset` set aside
```

`config.idp` starts as:

```
congregation my_api
specification_version = 1

code_generation = {
    languages = {
        rust#1.85.0 = {}
    }
}
```

The declared languages are a capability list only — a bare
`language#lang_version`. Which of them to generate, where, and for which package
versions is set in `comline.toml` (below).

The directory keeps the name you gave; the `congregation` name is that name
reduced to a valid Comline identifier (letters, digits and `_`), so
`comline package new my-api` produces the directory `my-api/` with `congregation my_api`.

After the first `comline package build`, a `.comline/` directory appears next to
`config.idp`. It holds the content-addressable store (`objects/`) and the version
ref (`refs/heads/main`). It is the package's version history, so commit it. Git dependencies aren't
fetched into it: they go to the shared cache outside the package
([`comline cache`](#comline-cache)).

## Versioning model

Comline stores every build as an immutable commit in an **append-only chain**
under `.comline/`, git-inspired and content-addressed. There are no branches and
history is never rewritten, so any past version stays reproducible.

Each `build` compares the new schemas against the previous version and bumps the
package version automatically, by the largest change it finds:

| bump | when | examples |
|---|---|---|
| **major** | a breaking change | removed struct/enum/field/variant/function, changed field type, added a required field |
| **minor** | a new feature | added struct/enum/protocol/error, added a variant, added an optional field, new schema file |
| **patch** | a modification | field made optional, docstring-only change |

The first build is version `0.1.0-dev.1`. A build with no schema changes keeps the
current version and does not add a commit. `comline store diff` runs this same
comparison between any two stored versions on demand.

The chain in `.comline/` is the only copy of this history — there is no publish
step yet. [`comline generation clean`](#comline-generation-clean) does **not** touch it.
[`comline store reset`](#comline-store) moves it aside, after which the next build
starts over at `0.1.0-dev.1`, and `comline store prune` then deletes what was
moved aside. When the format it is stored in changes,
[`comline store migrate`](#comline-store) migrates it.

## Commands

Every command accepts the [global flags](#global-flags). Run `comline <cmd>
--help` for the authoritative synopsis.

### `comline package`

`comline package` (short: `pkg`) creates a package, builds it, checks it and
releases it.

#### `comline package new`

```
comline package new <name> [--git]
```

Scaffold `<name>/` (see [Package layout](#package-layout)). Fails if the
directory already exists.

- `--git` — also run `git init` in the new package. If `git` is missing or fails,
  the package is still created and a warning is printed.

```bash
comline package new my-api
comline package new my-api --git
```

#### `comline package init`

```
comline package init [--name <name>] [--git]
```

Make the current directory a package: write what `package new` writes (see
[Package layout](#package-layout)) into it. Fails if there is a `config.idp`
already. Nothing that exists is overwritten: an existing `src/`, `comline.toml`
or `.gitignore` is left as it is, and the output says so.

- `--name <name>` — the package's name; by default, the directory's, reduced to
  a valid identifier as `new` does.
- `--git` — also run `git init`, unless the directory is already inside a git
  repository.

```bash
comline package init
comline package init --name my_api --git
```

#### `comline package check`

```
comline package check
```

Parse, resolve and validate every schema and the package config, reporting the
first error found. It writes **nothing** to `.comline/` (git dependencies are fetched
into the shared cache) and does **not** bump the version —
safe to run from editors, pre-commit hooks and CI lint steps.

```bash
comline package check
comline --path ./services/users check
```

Exit `0` if valid, `1` if a schema or the config is invalid, `2` if the directory
is not a Comline package.

#### `comline package build`

```
comline package build [--watch] [--reconcile <hash>]
```

Compile and validate every schema, then freeze the result into `.comline/`,
bumping the version per the [versioning model](#versioning-model). Prints the
version change, a grouped changelog, and the bump that was applied.

- `--watch` — rebuild on change; see [Watch mode](#watch-mode).
- `--reconcile <hash>` — for a Git merge whose conflict on
  `.comline/refs/heads/main` was resolved by picking one side: puts the
  dropped side's head (a full commit hash) back beside the current one, then
  builds, so the build joins the two lines. Refused for a hash that isn't a
  commit in `.comline/objects`.

When `.comline/refs/heads/main` holds two heads (a Git merge left it
conflicted, or `--reconcile`), the build reconciles them and says so: which
head the line continued from and which one it recorded as the second parent.

Every string and list needs a maximum ([bounds on types](https://comlineproject.github.io/docs/guides/idl/types/#every-string-and-list-has-a-maximum)).
A package written before bounds fails with one `bounds::unbounded` error per
position; the build then says how many there are and shows the
`settings = { bounds = { … } }` block that gives the package defaults
(`bounds.string.max`, `bounds.array.max`) in `config.idp`. On a terminal it
offers to add that block, with maxima you type in; it never picks them.

```bash
comline package build
comline package build --watch
comline package build --reconcile 3f9a…  # the full 64-character hash
```

#### `comline package release`

```
comline package release [1.0] [--raise <patch|minor|major> --reason <text>] [--yes]
```

Builds record history under pre-release versions (`0.3.0-dev.2`: the release
they lead to, and a count). A release is the version consumers see. This builds
first, then creates the version from the highest bump the changes since the
last release call for. The first release is `0.1.0`.

- `--raise <level> --reason <text>` — release a higher bump than the changes
  show (a behaviour change the schema can't express); the reason is recorded
  with the release. It never lowers the bump.
- `1.0` — make a 0.x package stable: it says what 1.0 commits to and what the
  package exposes, then releases `1.0.0`.
- `--yes`, `-y` — raising to major and releasing 1.0 ask on a terminal; without
  one they refuse with exit `2` unless this is given.

```bash
comline package release
comline package release --raise minor --reason "`ping` now retries on timeout"
comline package release 1.0
```

### `comline config`

`comline config` (short: `cfg`) writes, shows and checks `comline.toml`, the
file that says where and how code is generated.

A package's own `comline.toml` configures the package. A **consumer's** names
the package it generates, and lives in the consumer's own tree:

```toml
# client/comline.toml
package = "../api"
```

`comline generation` run in `client/` then writes `api`'s code into
`client/`: the file's paths (`out`, `generator`, `[doc] out`) are from its own
directory, and the package's schemas, `config.idp` and history are read from
`../api`. Nothing is written into the package.

The commands that read `comline.toml` (`generation`, `generation clean`, `doc`,
`inspect`, `deps list` and `config`) find it by walking up from the current
directory (or `--path`) to the nearest `comline.toml`, or to a package with no
`comline.toml` of its own (generated with the defaults). `--config <file>`
reads a given file instead, whatever it's named, so one directory can hold
several (`comline.client.toml`, `comline.server.toml`).

The commands that change a package or its history (`package`, `deps` other
than `list`, `store`, `fix`, `generation pin`) run in the package's own directory. In a
consumer's directory they say where the package is.

#### `comline config init`

```
comline config init [--package <dir> | --git <uri> [--commit <sha>]]
```

- **In a package:** write the default `comline.toml` (the one `package new`
  writes, every setting commented out). `--package` is refused there: a
  package's file configures the package itself.
- **Anywhere else:** write a consumer's `comline.toml` naming the package it
  generates. The package is `--package`'s directory, the commit `--git` and
  `--commit` name of a repository holding it at its root, or, on a terminal,
  asked for:

  ```text
  Where is the package?
    1) A directory on disk
    2) A git repository
    3) A registry (not available yet)
  >
  ```

  Without a terminal, `--package` or `--git` with `--commit` is needed (exit
  `2`); with one, `--git` without `--commit` asks for the commit. The package
  is checked first, and nothing is written for one that doesn't resolve:
  - a directory needs a `config.idp`. It's given from where the command runs
    and written from the file's directory, so
    `comline config init --path apps/client --package api` writes
    `package = "../../api"`;
  - a commit is named by its SHA (a branch or tag would move on), fetched into
    the shared cache ([`comline cache`](#comline-cache)), and needs a
    `config.idp` at the repository's root. It's written as
    `package = { git = "<uri>", commit = "<sha>" }`.

Fails if the directory already has a `comline.toml`.

```bash
comline config init
comline config init --package ../api
comline config init --git https://github.com/acme/api --commit 4f2c9e1d…
```

#### `comline config show`

```
comline config show
```

Which `comline.toml` a run here reads, the package it generates, each target as
it resolves (language and version, output, mode, layout, versions, generator,
`validate_on_decode` when it's off) and the `[doc]` output and formats. Reads
only.

#### `comline config check`

```
comline config check
```

Check the `comline.toml` a run here reads: it parses (an unknown key is an
error), the package it names exists and compiles, every target resolves
against the languages the package declares, and `[doc]` resolves. Writes
nothing. `comline package check` checks the package itself.

### `comline deps add`

```
comline deps add <dir> [--no-hash]
comline deps add --git <uri> --commit <sha> --version <version> [--no-hash]
```

Declare another Comline package as a dependency. It is named by its own
`config.idp`: a package that declares `congregation shared_types` is added as
`shared_types` and imported as `use shared_types::models::Thing` (a git one is
fetched before its name is known). It is resolved first, the way `check` resolves it,
so an entry that wouldn't resolve is never written:

- `<dir>` — a package on disk, relative to this package's directory (written to
  `config.idp` as given);
- `--git <uri> --commit <sha> --version <version>` — a commit of a git
  repository, fetched into the shared cache ([`comline cache`](#comline-cache))
  with the `git` binary.
  `--version` is the version that commit stands for.

The entry goes into `config.idp`'s `dependencies` block, created at the end of
the file if there isn't one, in the file's own indentation; every other line is
left as written. Its `hash` is pinned to the content just compiled, so if the
dependency changes later, `check` and `build` fail until the pin is updated.

- `--no-hash` — don't pin the hash (say, a path dependency still being worked
  on).

```bash
comline deps add ../shared-types
comline deps add --git https://github.com/acme/net --commit 4f2c9e1 --version 1.2.0
```

Exit `0` once added, `1` if the dependency doesn't resolve or can't be added
(its name is already declared, or is already one of this package's own
namespaces), `2` if the directory is not a Comline package.

### `comline deps pin`

```
comline deps pin <name> [--commit <sha> --version <version>] [--accept-unverified]
```

Pin a dependency's `hash` to the content it has now. For a dependency that
changed on purpose: `check` and `build` fail on the old pin
(`hash mismatch`) until it's updated. The dependency is resolved first, the way
[`deps add`](#comline-deps-add) resolves it (a git pin is fetched into the
shared cache, then compiled), so a dependency that doesn't resolve is
never pinned. Only its entry in `config.idp` changes; every other line is left
as written. An entry written without a hash (`deps add --no-hash`) gains one.

The old and new hash are printed. If they're the same, it says so and writes
nothing.

- `--commit <sha> --version <version>` — move a git dependency to another
  commit in the same step (both together, git dependencies only).
- `--accept-unverified` — if the new content gives up more through
  `@unverified` than the entry already accepts, what it gives up is shown and,
  on a terminal, you are asked to accept it; without a terminal this flag
  accepts it. The same steps as `deps add`. Nothing is written unless it's
  accepted.

```bash
comline deps pin shared_types
comline deps pin net --commit 9b1d3e7 --version 1.3.0
```

```
$ comline --plain deps pin shared_types
Resolving shared_types
Pinned shared_types in config.idp
  was: blake3:4b2c2573d7022c99ff9c66922673441b9b4cc36b79e5e6bdfee2251cf3ad10d1
  now: blake3:b9684859cabadf2f66d72f47811581ec4fdbd2821816008d3e85bf550f3fae7a
```

Exit `0` once pinned or already pinned, `1` if the dependency isn't declared,
doesn't resolve or can't be written, `2` if it needs accepting and there's no
terminal and no flag, or the directory is not a Comline package.

### `comline deps list`

```
comline deps list [--json]
```

One line per dependency in `config.idp`: its name, where it comes from (a path,
or a git URI at a short commit and its version), what its hash is pinned to
(`unpinned` if there is none), and what `accept_unverified` accepts of it, if
anything.

```
$ comline --plain deps list
billing  path ../billing                                  blake3:4b2c2573d702  accepts Billing (schema agreement and wire agreement)
net      git https://github.com/acme/net@9b1d3e7 (1.3.0)  blake3:d476bafdea0f
scratch  path ../scratch                                  unpinned
```

It only reads `config.idp`: nothing is resolved or fetched, so it never uses
the network, and nothing is written, `.comline/` included. What it shows is what
the file says, not whether the dependency still matches it (that's `check`).

`--json` prints the same as `{ "dependencies": [...] }` on stdout, one object
per dependency with the full values: `name`, `source` (`{ "kind": "path",
"path" }` or `{ "kind": "git", "uri", "commit", "version" }`), `hash` (`null` if
unpinned), and `accept_unverified` (each accepted protocol with its guarantees,
as `config.idp` names them). With none declared the text report is empty and
the JSON's list is `[]`.

Exit `0`, or `2` if the directory is not a Comline package.

### `comline deps remove`

```
comline deps remove <name> [--dry-run]
```

Take `<name>`'s entry out of `config.idp`'s `dependencies` block. Only that
entry goes; every other line is left as written.

If a schema still imports it (`use <name>::...`), it isn't removed: the error
lists each use by file and line, and nothing is written, `--dry-run` or not.

- `--dry-run` — show the entry that would be removed without writing anything.

```bash
comline deps remove shared_types
comline deps remove shared_types --dry-run
```

```
$ comline --plain deps remove shared
error: can't remove `shared`: 1 schema statement still imports it:
  src/holder.ids:1  use shared::models::Thing

remove or change those first; config.idp is unchanged
```

A name that isn't declared is an error that lists the ones that are. Exit `0`
once removed, `1` if it's still imported, isn't declared or can't be removed,
`2` if the directory is not a Comline package.

### `comline fmt`

```
comline fmt [PATH...] [--check | --print-config | --explain]
```

Format schemas (`.ids`) and package configs (`.idp`) in place with
[comline-formatter](https://github.com/ComlineProject/formatter), the same
formatter the language server runs. Without paths it formats the package:
`config.idp` and every schema below it, skipping hidden directories
(`.comline/`, `.git/`), `target/` and `node_modules/`. With paths, those files
and the schemas under those directories, inside a package or not.

Each file is formatted with the nearest `format.idf` or `comline-format.kdl`
above it (indentation, width, presets such as `fields = aligned`, and spacing
rules on named parts of the grammar), or the defaults without one. A file is
written only when its formatted text keeps its tokens and comments and
formatting it again changes nothing; a file that doesn't parse is reported and
left alone, and the rest are still formatted.

| Flag | |
|---|---|
| `--check` | Write nothing; list the files that aren't formatted and exit `1` if there are any. For CI. |
| `--print-config` | Show the configuration for the package (or the first path) and where each value comes from. |
| `--explain` | Show each place a rule or option of the configuration gave way, and why. |

```bash
comline fmt
comline fmt --check
comline fmt src/api.ids
comline fmt --print-config
```

Exit `0` once formatted (or, with `--check`, when everything is), `1` if a file
isn't formatted (`--check`), doesn't parse, or two of the configuration's rules
disagree about it, `2` if there are no paths and the directory is not a Comline
package.

### `comline store`

```
comline store status
comline store migrate [--check] [--assume-format <N>] [--map <FILE>] [--restart]
comline store verify
comline store prune [--force]
comline store reset [--force]
comline store diff <old> [<new>]
```

Look after `.comline/`, the package's version history: compare its versions
([`store diff`](#comline-store-diff)), and keep it usable when the IR format it
is stored in changes. **Nothing is
deleted or changed unless you run the command that does it.** `package build` and
`package release` stop on a store they can't use as it is, say so, and name the command
that fixes it (exit `2`). On a terminal they ask whether to run
`comline store migrate` and go on if you say yes; without a terminal (CI) they
fail with that message. They never reset, and never offer to. No flag or
environment variable makes a command migrate or reset by itself.

- `status` shows the format the store is stamped with and the one this comline
  writes, whether it can be used as it is, each version with the unknowns it
  records, and the backups there are. Reads only.
- `migrate` migrates the store a step at a time. The new store is written beside
  the old one (`.comline.migrating/`), verified, and swapped in; the old one is
  kept as `.comline.format-N.bak/`.
  An interrupted migration is finished by running it again; on a migrated store
  it does nothing.
  - `--check` plans the migration and stops. It writes nothing, and prints what
    would happen. Exit `0`: nothing to do. `2`: it would migrate. `3`: it would
    be refused (the reason is printed). It runs in CI as a guard ("the
    checked-in store is current") and by hand before an upgrade.
  - `--assume-format <N>` names the format of a store that has lost its
    `FORMAT_VERSION` stamp. Every object must decode under it.
  - `--map <FILE>` writes the old and new hash of every commit, one
    `<old> <new>` line each, oldest first, for anything outside the store that
    recorded a hash.
  - `--restart` removes a partial `.comline.migrating/` (one that failed
    verification, or that the store has moved on from) and migrates again.
- `verify` checks that every object matches its hash, every reference resolves
  and every version decodes. A damaged store names the file (exit `1`). Reads
  only.
- `prune` removes the `.comline.format-N.bak/` backups, only if the store that
  replaced them passes `verify`. Nothing else removes one, however old. It also
  removes `.comline/deps-cache/`, where git dependencies were checked out before
  the shared cache (`package check` says when there's one). On a terminal it
  lists exactly what it would remove and asks; without one it refuses with exit
  `2` unless `--force` is given. With nothing to remove it says so, asks nothing
  and exits `0`.
- `reset` moves `.comline/` to `.comline.format-N.bak/` and starts a new store
  at the next build. It is for a store with no path to the current format. It
  deletes nothing, and a store written by a newer comline
  is never reset. On a terminal it shows what it will do and asks; without one
  it refuses with exit `2` unless `--force` is given. To delete the history for
  good, run `prune` after it. Generated code is left alone; `generation clean`
  removes it.

`comline package new` adds `.comline.*.bak/` to the `.gitignore` it writes, so a backup
shows up as ignored, not as something to commit.

```bash
comline store migrate --check   # exit 0, 2 or 3
comline store migrate
comline store prune
```

#### `comline store diff`

```
comline store diff <old> [<new>]
```

Compare two frozen versions from `.comline/` and print the breaking changes, new
features and modifications between them — the same report `package build` shows, on
demand. `<new>` defaults to `HEAD`.

Each argument is one of:

- a **version string**, e.g. `0.2.0`
- a **commit hash** (full, or a prefix of 4+ characters)
- **`HEAD`** — the latest build

```bash
comline store diff 0.1.0 0.2.0
comline store diff 0.1.0            # 0.1.0 against HEAD
comline store diff 0.1.0-dev.1 HEAD
```

Fails with exit `2` if the package has never been built, and exit `1` if an
argument matches no stored version (the error lists the versions that exist).

### `comline cache`

```
comline cache dir
comline cache clean
```

Git dependencies, and packages a consumer's `comline.toml` names by a git
commit, are fetched into one cache shared by every package and consumer on the
machine: `COMLINE_CACHE` when it's set, else `comline` in the platform's cache
directory (`$XDG_CACHE_HOME` or `~/.cache` on Linux, `~/Library/Caches` on
macOS, `%LOCALAPPDATA%` on Windows). Each repository is kept once, and each
pinned commit is checked out once, whoever asks for it. A checkout that was
changed by hand is checked out again, and the log says so.

- `dir` prints where the cache is.
- `clean` removes every repository and checkout in it (its `git/`). They're
  fetched again when next resolved, so it asks nothing. The directory
  `COMLINE_CACHE` names is left in place.

### `comline component`

```
comline component add <name> [--version <version>] [--from <repository>] [--hash <hash>] [--symbols]
comline component add <file> [--name <owner>/<name>] [--hash <hash>] [--symbols <file>]
comline component list [--json]
comline component remove <name> [--version <version>]
```

A component is a generator or a documentation renderer: a `.wasm` with a name, a
version and a hash. Installed components are kept in one place for every package
on the machine: `COMLINE_COMPONENTS` when it's set, else `comline/components` in
the platform's data directory (`$XDG_DATA_HOME` or `~/.local/share` on Linux,
`~/Library/Application Support` on macOS, `%LOCALAPPDATA%` on Windows).
`comline cache clean` doesn't touch them.

**What uses them.** `comline generation` and `comline doc` take a component
that `comline.toml` names, in a target's `generator` or in `[doc] renderer`:

```toml
[[generate.target]]
language  = "go"
generator = { name = "acme/go", version = "0.2.0" }   # `version` is optional
```

Without a `version` it's the newest one installed. Where nothing is named:

- **Comline's own component** (`comline/…`) is used, in its newest version that
  this `comline` can run. No generator is built into `comline`. The Markdown and
  HTML renderers are, and an installed one takes their place unless it's older.
- **Anyone else's** is used only for a language or format that Comline has none
  for, so installing one never changes what other projects generate. If two
  offer the same one, `comline.toml` has to name one of them.

`generation` and `doc` say which installed one they used, and `comline config
show` says which each target gets. `package build` and `comline targets` go by
the same choice. A component that changed since it was installed isn't run.

**When one is missing.** Comline releases a generator for Rust and one for
TypeScript. The first time a command needs one of them, you're asked:

```
Install comline/rust 0.1.0 (598 KB)? [Y/n]
```

`package new`, `package init`, `package build` and `generation` ask, and
`generation` also asks for one that `comline.toml` names. So does `doc`, for
Comline's HTML renderer, when `[doc] renderer` names it (`comline/doc-html`).
Nothing is installed without an answer. With no terminal, as in CI, they stop
(exit `2`) before downloading anything and print the `comline component add` line
to run. `package new` and `package init` print it and carry on. Anyone else's
component is never offered.

So a CI job installs what its package generates first. With a version, it stays the
same one until you change it:

```bash
comline component add comline/rust --version 0.1.0
```

- `add <name>` downloads a release and installs it: the newest this `comline` can
  use, or exactly `--version`. A pre-release is only taken by its version. The
  file has to match the hash in its release.
- `add <file>` installs a release's archive (`.tar.gz`), which says its own name,
  or a `.wasm`, which needs `--name`. That's the way in for a machine without a
  network.
- Either way the component is run once, with no access to files, the environment
  or the network, to ask what it is and which version. Nothing but a `.wasm` is
  ever run. Adding the same one again changes nothing, or repairs a damaged copy.
  Another file with the same name and version is refused until the installed one
  is removed.
- `add --symbols` also installs its debug symbols: the same build's `.wasm`
  before it was stripped. They're downloaded, or for a file, `--symbols <file>`
  says where they are. Symbols of another build are refused. For a component
  that's already installed, add it again with this option.
- `list` shows each component's name, version, hash and what it generates or
  renders. `--json` has everything it says about itself. An entry that can't be
  read is a warning, and the rest are still listed.
- `remove` removes one with its symbols, without asking. With several versions
  installed, `--version` says which.

**Where releases come from.** `comline/…` is Comline's own, released from its
repositories. For anyone else's, `--from` says which repository:

```bash
comline component add acme/go --from https://github.com/acme/comline-go
```

Comline checked none of those, so you're shown its hash and asked before it's
downloaded. Without a terminal it's refused (exit `2`), unless `--hash` names the
exact file to accept. The hash also works for Comline's own, to pin one in CI.

The repository tags a version `generator-v<version>`, which `git` lists. A release
has its files where GitHub and Forgejo keep them, and one of them,
`comline-gen-<name>.json`, says what the others are. Comline's renderers are
released from one repository, so their name is in the tag: `doc-html-v<version>`,
with `comline-doc-html.json`. The
[shared release workflow](https://github.com/ComlineProject/.github#generator-buildyml)
makes them. Downloads use the system's certificates, and a proxy from
`HTTPS_PROXY`.

```bash
comline component add comline/rust
comline component add comline-gen-rust.tar.gz
comline component add my-generator.wasm --name acme/go
comline component list
comline component remove comline/rust
```

### `comline generation`

```
comline generation [--target <lang>] [--out <dir>] [--layout <template>] [--mode <mode>] [--external-std] [--watch]
comline generation clean [--dry-run] [--target <lang>]
```

`gen` is short for `generation`.

Validate the package, then write generated code for each target. Unlike `build`,
this **does not** freeze a version or write to `.comline/` — it stops after
validation.

**Wire numbers.** Protocols on `comline.call@3` or `comline.handshake@2` (the defaults) need
the package's facts: each protocol's and function's wire number, its line and
its "since" versions. When the working tree is what the last build froze,
`generation` uses that build's facts. Otherwise it works them out as the next
`comline package build` would, against the last release and every retired number,
without writing anything. A package that was never built generates too. The
numbers stay provisional until `comline package release`, as a build's are.

**Targets** come from `[[generate.target]]` in `comline.toml`; if that file lists
none, from `code_generation.languages` in `config.idp`.

**Where the code goes** is set in `comline.toml`'s `[generate]` table:

```toml
[generate]
out              = "generated"                            # output root, relative to comline.toml
layout           = "{{language}}/{{namespace}}.{{ext}}"   # path of each file under the root
mode             = "code"                                 # code (loose source) | lib (a buildable package)
external_std     = false                                  # reference comline_std instead of inlining it (rust only)
package_versions = "latest"                               # latest | all | ["0.3.0", "0.4.0"]

# optional, one per target you want to pin or override:
[[generate.target]]
language = "rust"
out      = "bindings"
```

`out` is for generated code only: `generation` overwrites files in it, and
`generation clean` removes it whole. It can't be a `.comline/` directory or the
package's `src/`, or any directory inside either, nor the project's own
directory or one above it. In a consumer's `comline.toml`, `src/generated` is
fine: there are no schemas in its `src/`. `layout` can't leave `out`, with `..`
or a leading `/`.

`comline.toml` is committed, consumer-owned, and never frozen. With no
`comline.toml` (or an all-commented one), the defaults above apply. Layout
variables: `{{language}}`, `{{namespace}}` (`/`-joined), `{{ext}}`,
`{{lang_version}}`, `{{spec_version}}`, `{{package_version}}`.

**Editor support.** `comline.toml` has a JSON Schema, generated from the
same types `comline generation` parses it with, at
`https://comlineproject.github.io/docs/schemas/comline-toml/0.x.json`. A
`comline package new` package's `comline.toml` starts with a line naming it:

```toml
#:schema https://comlineproject.github.io/docs/schemas/comline-toml/0.x.json
```

It's a TOML comment, so `comline` ignores it; editors using Taplo (Even
Better TOML in VS Code) read it, and complete keys, describe them, and flag
an unknown key or a wrong value (`mode = "dylib"`) as you type. Add the line
to an existing `comline.toml` to get the same.

**`layout` only applies to `code` mode.** A `lib`-mode target ignores it
entirely (`comline generation` warns if you set one) and always writes the
crate's fixed internal shape (`Cargo.toml`, `src/lib.rs`, …) at
`<out>/<language>/` — unless the target sets `flatten = true`, which writes it
straight into `out` instead:

```toml
[[generate.target]]
language = "rust"
mode     = "lib"
out      = "../my-rust-crate/"
flatten  = true   # crate lands at out/ directly, not out/rust/
```

`flatten` only means something for `lib`/`dylib` targets with their own `out`
— flattening a shared `out` across several `lib` targets would land two
crates in the same directory.

**Generators.** None is built in: a target uses the
[installed component](#comline-component) for its language, another component it
names, or a file:

```toml
[[generate.target]]
generator = "tools/comline-gen-go.wasm"   # or a native executable
language  = "go"                          # optional if the generator offers one language
timeout   = 120                           # seconds per call, default 60
```

A string is a path, relative to `comline.toml`'s directory. The generator
speaks the generator protocol: one CBOR request on stdin, one CBOR response on
stdout. `comline` asks it to describe itself first, and refuses one whose
protocol version or IR format it doesn't share, naming both sides, or one that
doesn't offer the target's language at its version. `language` picks among the
languages it offers and must still be one `config.idp` declares; `lang_version`
applies as for any other.

- A **`.wasm`** runs in wasmi, an interpreter (cargo feature `gen-wasm`, on by
  default), sandboxed: no directories, no environment variables, no network,
  no arguments beyond `argv[0]`, and at most 1 GiB of memory. Build it for WASI
  preview 1 (`wasm32-wasip1` in Rust) and without SIMD instructions, which
  wasmi refuses here.
- **Anything else** runs as a native process with an empty environment. It isn't
  sandboxed: run only executables you trust.
- Either is stopped after `timeout` seconds, and refused if it writes more than
  256 MiB to stdout or generates more than 256 MiB of files. Its stderr is
  shown prefixed with its file name, up to 64 KiB.
- Every path in its response must be relative and normalized: no `..` or `.`
  components, no absolute paths, no drive or UNC prefixes (`:`, `\`), no empty
  components, no NUL. A response with any bad path is refused whole, and
  nothing from it is written.

**Which versions.** `package_versions = "latest"` (the default) generates the
working tree — no `.comline/` read. `"all"` generates every committed version in
the CAS chain; `["0.3.0", "0.4.0"]` (versions or commit hashes) generates just
those. Anything but `latest` requires the package to have been built at least
once, and — because more than one version would otherwise write to the same
paths — the `layout` must contain `{{package_version}}`. For `latest`,
`{{package_version}}` is the last committed version (empty if never built).

- `--target <lang>` — only this language (case-insensitive). Errors if nothing
  matches.
- `--out <dir>` / `--layout <template>` / `--mode <mode>` / `--external-std` —
  override one target's `[generate]` values. When more than one target is
  configured they require `--target` (otherwise it is ambiguous which they
  apply to).
- `COMLINE_GENERATE_OUT` / `COMLINE_GENERATE_LAYOUT` / `COMLINE_GENERATE_MODE` /
  `COMLINE_GENERATE_EXTERNAL_STD` — the same overrides from the environment,
  sitting just below the flags but applied to **every** target (handy in CI).
  A flag still wins for its target.
- `--watch` — regenerate on change; see [Watch mode](#watch-mode).

**`external_std` (Rust only).** When on, `std` is referenced as its own
`comline_std` crate (a git dependency `lib` mode adds to the generated
`Cargo.toml` automatically) instead of being re-emitted into the output on
every run — a reference qualifies to `comline_std::http::Request` instead of
a locally-inlined `crate::std::http::Request`. `code` mode has no manifest to
edit on your behalf, so a file that ends up referencing it carries a comment
naming the dependency line to add by hand. Default `false` (inlined,
unchanged).

Currently `rust` and `typescript` are the generators; `code` mode is
implemented for both and `lib` mode for `rust`. `dylib`, and `lib` for other
languages, fail with a clear message.

```bash
comline generation
comline generation --target rust --out ./bindings
comline -p ./schemas generation --target rust
```

```
• Generating code (in schemas/)
  ⚙️  language: rust, version: 1.85.0
       main.ids → generated/rust/main.rs
       other.ids → generated/rust/other.rs
✓ Generated 2 file(s)
```

The working directory is named on the header; each line under a target maps a
source schema to the file written for it (`--plain` uses `->`).

#### `comline generation clean`

```
comline generation clean [--dry-run] [--target <lang>]
```

Remove what `generation` wrote: the whole output root (e.g. `generated/`), with
anything else that's in it. An `out` that `generation` refuses is refused here
too.
Resolved the same way `generation` resolves output (`comline.toml` `[generate]`,
else `config.idp`'s declared languages).

Does **not** touch `.comline/`. Generated code is regenerable; the version
history is not — [`comline store reset`](#comline-store) starts a new one.

- `--dry-run` — list what would be removed without deleting anything.
- `--target <lang>`, `-t` — only remove that language's output, and only its own
  files from a root another language writes to; a language no target matches is
  an error, as it is for `generation --target`.

Needs the package to compile to know what `generation` would have written; if it
does not, there is nothing to clean.

```bash
comline generation clean --dry-run
comline generation clean
comline generation clean --target rust
```

#### `comline generation pin`

```
comline generation pin [--target <lang>] [--generator <name>[@<version>]] [--dry-run] [--allow-unsafe <name>]...
```

Name, in `config.idp`, the exact generator each declared language was proven
with:

```text
rust#1.85.0 = {
    generator = {
        name = "comline/rust"
        version = "0.1.0"
        hash = "blake3:…"
    }
}
```

The installed generator runs over the whole package first, and nothing it
generates is written. `config.idp` changes only when every language worked, and
only in these entries. `comline package build` never writes them.

- `--target <lang>` pins only that language.
- `--generator <name>[@<version>]` uses that installed generator, for the
  languages it generates, in place of the one `comline generation` would take.
- `--dry-run` runs the generators and says what would change.
- `--allow-unsafe <name>` uses a component that isn't trusted, once.

A build linked with `comline component link` can't be named, as nobody else can
get it. When the new generator supports less than the one named before, the
command says what, if the earlier one is still installed.

The entry is part of the package: changing it calls for a patch release, and
moves the hash that dependants pin.

### `comline doc`

```
comline doc [--out <dir>] [--version <v>] [--changelog-from <v>] [--format <f>[,<f>...]] [--open]
comline doc open [<format>] [--out <dir>]
```

Write the package's documentation for every version: each release, each dev
build and the unreleased working state (when it differs from the last build).
Nothing is written to `.comline/`.

Each format lands in `<out>/<format>/`, with one folder per version:
`0.2.0/`, `0.3.0-dev.2/`, and `unreleased/` for the working tree. Each
version carries the changelog from the version before it, computed by core's
`comline store diff` rules.

- **Pages** (`markdown`, the default, rendered by the official renderer linked
  into `comline`): per version, `index.md` (the package, its `//!` header, its
  modules), one page per module (`types::user` is `types/user.md`) with its
  `//!` header and every unit with its `///` docs, fields, arguments and each
  protocol's wire summary, `changelog.md`, and `nav.yml`, a `nav` for mkdocs
  or zensical. `<out>/markdown/index.md` lists the versions. Switching
  versions on a published site is left to site tooling, such as
  [mike](https://github.com/jimporter/mike) for mkdocs.
- **`html`** writes a self-contained static site per version, rendered by the
  official HTML renderer, also linked in: `index.html`, one page per module
  (`types/user.html`), `changelog.html`, `style.css` and `search.js`. It has
  the same content as the Markdown pages, plus a sidebar of modules and units,
  a search box over the units, a version picker in the header, and light and
  dark themes that follow the OS setting. The picker opens the same page and
  unit in the chosen version, or that version's index with a note when it has
  no such page. At `<out>/html/`, `index.html` points at the latest version
  (the newest release, else the newest dev build), and `compare.html`
  compares versions: two show what changed between them, grouped by unit and
  labelled major, minor or patch; more show a grid of every unit and member
  per version. The labels come from the changelogs core computed between each
  version and the one before it; the page never judges a change itself.
  Nothing loads from the network and every link is relative, so the site opens
  straight from disk or from any static host.
- **`json`** writes each version's documentation model, `model.json`, in the
  shape of core's `schemas/doc-model.json`, and `<out>/json/index.json`
  listing the versions.

| Flag | Default | Meaning |
|---|---|---|
| `--out <dir>` | `[doc] out`, else `docs/api` | where to write, relative to the package |
| `--version <v>` | every version | document only this built version (a version string, a commit hash, or `HEAD`), into `<out>/<format>/<v>/` |
| `--changelog-from <v>` | `[doc] changelog_from` | with `--version`: add what changed from built version `<v>` |
| `--format <f>` | `[doc] formats`, else `markdown` | `markdown`, `html`, `json`, or another id the `[doc] renderer` offers; repeat it or separate with commas |
| `--open` | off | after rendering, open the first format's index (see `comline doc open`); with `--version`, that version's own index |

A module's summary table lists each unit with its summary, then a **Type**
column (a constant's type, a type alias's target; linked where it can be) and
a **Value** column (a constant's value), each only when some unit in the module
has one. Structs, enums, protocols and the like leave both cells empty.

#### `comline doc open [<format>]`

Open the generated documentation with the system's default handler:
`<out>/<format>/index.html`, `index.md` or `index.json`, for `html`,
`markdown` or `json`. `--out` is read as `comline doc` reads it.

- With no `<format>`, `html` if it is among `[doc] formats` or already
  rendered (say by `comline doc --format html`), else the first configured
  format.
- If that file isn't there, the format is rendered first, exactly as
  `comline doc --format <format>` would. If it is, it is opened as it is,
  without re-rendering; the command says so in one line and how to refresh
  (`comline doc --format <format>`).
- HTML opens in the browser named by `$BROWSER`, else the system's default
  (`xdg-open`, `open`, or the Windows shell); Markdown and JSON open in
  whatever the system associates with the file.
- It prints the absolute path it opens. With no display, or when nothing
  opens, it prints that path and a hint instead, and exits `0`.

**Caching.** A built version never changes, so its folder is kept between
runs. `<out>/<format>/.comline-doc.json` records the key each folder was
rendered with: its commit, the commit of the version before it, the renderer
and its version, the model version and the links. A built-in renderer's
version carries a content hash of its sources and assets (`0.1.0+<hash>`),
so a `comline` with a changed renderer re-renders every folder; an external
or installed renderer is keyed by its file's hash. A run re-renders only the
folders whose key changed, which is the unreleased state and new versions,
and removes the folders of versions no longer listed.

A built version keeps no source, so its protocols have no wire summary, and a
version built before headers were stored has no `//!` headers. Its pages say
so in a note.

`comline.toml`'s `[doc]` table:

```toml
[doc]
out = "docs/api"
formats = ["html", "markdown", "json"]
versions = { last = 5 }                  # or "all" (the default), { since = "0.3.0" }, { releases_only = true }
renderer = "renderers/my-renderer.wasm"  # optional: an external renderer
timeout = 60                             # seconds per call to `renderer`
links = { std = "https://comlineproject.github.io/docs/reference/package/schema/std/" }
changelog_from = "0.1.0"                 # with --version only
```

- `versions` trims the list. `last = N` keeps the newest N (the unreleased
  state counts as one), `since` keeps that version and newer, and
  `releases_only` keeps releases alone (no dev builds and no unreleased
  state). They combine, applied in that reverse order: `releases_only`, then
  `since`, then `last`.
- `renderer` is a path, relative to `comline.toml`'s directory, or an
  [installed component](#comline-component):
  `renderer = { name = "acme/pages" }`. Left out, each format is rendered by
  an installed renderer or the built-in one, as described there. The one it
  names renders every format but `json`, so it has to offer them all.
- It is run exactly like an external `generator`: a `.wasm` in
  wasmi with no filesystem, environment or network, a native executable with
  an empty environment, the same limits and path checks. It must list the
  format in its `Describe` answer's `renderers`. One that doesn't render a
  site index (`sites` in its `Describe` answer) still renders every version's
  folder.
- `links` maps a dependency (or `std`) to the base URL of its documentation. A
  type from it links to `<base>/<module>/#<anchor>`; a dependency not listed is
  plain text.

`comline package new` adds `docs/api/html/` to `.gitignore`.

```bash
comline doc
comline doc --format html,markdown
comline doc --version 0.2.0 --changelog-from 0.1.0
comline doc --format html --out site
comline doc --format json
comline doc --open
comline doc open
comline doc open markdown
```

### `comline inspect`

```
comline inspect [--json]
```

What each protocol speaks on the wire, and which guarantees it keeps. Like
`check`, it compiles the package and writes nothing to `.comline/`.

For each protocol, a short header names the format, envelope and handshake it
resolves to, with their parameters and where each came from:

| Source | Meaning |
|---|---|
| `from @envelope` / `from @handshake` | the protocol's own annotation |
| `from config.idp ...` | the package's `wire.format`, `wire.envelope` or `wire.handshake` |
| `core's default` | nothing named one: `comline.packed@1`, `comline.call@3`, `comline.handshake@2` (`comline.handshake@1` on any envelope but `comline.call@3`) |
| `JSON-RPC's format` | the envelope implies a format (JSON-RPC's is JSON, and the line names the envelope by its title) and the package names no format |

Then one row per guarantee (schema agreement, wire agreement, wire
conformance, version honesty), held or given up. A given-up row says why, and
whether it has been accepted. A dependency's protocol is accepted by this
package's `accept_unverified`. Who accepts this package's own protocols isn't
known here: each consumer does that in its own `config.idp`. A protocol's
`@unverified` reason is in its header.

Wire conformance is held for a custom format or envelope that ships vectors.
Its row then says so, and that no run of an implementation is recorded: vectors
say what an implementation has to do, and
[`comline conformance`](#comline-conformance) whether one does.

```
$ comline --plain inspect
protocol api::Legacy (shop)
  format     json@1                   JSON-RPC's format
  envelope   jsonrpc@1 (method_names = qualified) from @envelope
  handshake  none                     from @handshake
  unverified "the 2009 gateway can't run a handshake"

  schema agreement       given up
      because handshake `none`
      acceptance: up to each consumer's config.idp
  wire agreement         given up
      because handshake `none`
      acceptance: up to each consumer's config.idp
  wire conformance       held
  version honesty        held
```

The report goes to stdout. `--json` prints the same as JSON, as
`{ "protocols": [...] }`, with each choice's `source` given as `annotation`,
`package_default`, `core_default` or `envelope`. Each guarantee's `acceptance`
is `{ "state": "not_needed" | "unknown" | "not_accepted" }`, or
`{ "state": "accepted", "by": "<package>" }`.

A protocol's compatibility facts (its line, version and shape hash) aren't
shown, because they aren't built yet (core#119).

Exit `0` on success, `1` if a schema or the config is invalid, `2` if the
directory is not a Comline package.

### `comline conformance`

```
comline conformance --impl "<command line>" [--wire <name>]... [--corpus <dir>] [--timeout <secs>]
```

Run an implementation of a wire profile against its vectors, the way the
official runtimes are proven against the official corpus. A package that
declares a wire profile under `wire.declares` in `config.idp` ships its vectors
**beside its profile**: the profile's path with `.json` replaced by
`.vectors.json`.

```
wire = {
    declares = {
        "com.acme.lines@1" = { kind = "envelope" profile = "profiles/lines.json" }
    }
}
```

```
profiles/lines.json           the profile: facts, each naming the cases that prove it
profiles/lines.vectors.json   the vectors: {"feature": ..., "cases": [...]}
```

The vectors file and the profile are in the conformance corpus's case
format, a public spec (early days, versioned in its `VERSION`), documented in
ComlineProject/specification's README. Every case in the
file is run, and each profile fact's `proven_by` names cases in it.

The implementation is a process speaking the conformance **ops protocol**,
as `comline-reference` does: newline-delimited JSON requests on stdin, one
reply line each on stdout, exit 0 when stdin ends. Its `version` reply lists
the wire profiles it implements under `formats`, `envelopes` and `handshakes`. It runs once,
with every question sent up front (a case's questions never depend on the
answers), under the same rules as an external generator: a cleared
environment, a time limit (`--timeout`, 60 seconds by default) and a capped
stdout; its stderr is shown, prefixed with its name. The command line is
split on whitespace (no shell quoting); a bare program name is looked up on
`PATH`.

The report, on stderr, gives per wire profile the cases that pass, each profile
fact as proven or not (and why), and each failed case, an encode with a
byte diff:

```
com.acme.lines@1 (envelope): 4/5 case(s) pass
  proven  calls: by_name
error unproven  errors: by_ordinal — case `lines/error` failed
error lines/error failed: encodes wrong:
      expected: 455252203720322036653666
           got: 455252203720332036653666
                            ^^ byte 6 differs
```

A failed case, a case the implementation reports as not implemented, or an
unproven fact makes the exit code `1`.

- `--impl <command line>`: the implementation.
- `--wire <name>`: only this wire profile (repeatable). Default: every
  wire profile the package declares.
- `--corpus <dir>`: run a copy of ComlineProject/specification
  (`profiles/<name>.json`, `vectors/*.json`) instead of the package's
  declarations: the official wire profiles (`comline.packed@1`, `comline.call@2`, ...),
  whose vectors live there. Each wire profile runs every
  case of the features its profile's facts name.
- `--timeout <secs>`: how long the implementation may take for all the
  cases together.

```bash
comline conformance --impl ./target/release/acme-lines-conformance
comline conformance --impl comline-reference --corpus ../specification --wire comline.packed@1
```

### `comline trace run`

```
comline trace run [--directory <dir>] -- <command>...
```

Run a command, and show what [`trace watch`](#comline-trace-watch) shows of it, from
the first call on. 64-bit Linux only, for now.

The program has to record. A debug build does by itself, and a release build needs a
line of code (see [`trace watch`](#comline-trace-watch)). `comline` sets `COMLINE_TRACE`
to a directory of this run's own, so whatever records there was started by the command.
That's why `cargo run` and scripts work.

- **On a terminal,** the calls are drawn below what the command prints, which scrolls
  by above them. For that, its output goes through a pipe: the program doesn't see a
  terminal, and many then drop their colors.
- **With `--plain`, or when stderr isn't a terminal,** the command keeps this one's
  output, and each call is a line.
- **What `comline` prints goes to stderr,** so stdout is the command's alone and can be
  piped on.
- **It ends with the command,** and with its exit code. Ctrl-C reaches the command, and
  so does a signal that's sent to `comline`.
- **One process is shown at a time,** with all its traces: the first that records, and
  when it ends, the next. Others that record meanwhile are named, with the command that
  shows them.
- **A crash can be looked at afterwards.** If the command fails, and nobody stopped it,
  the traces of processes that ended without closing theirs stay, and it says how to
  show them. The newest three runs with such traces are kept.

`--directory <dir>` makes the run's directory in `<dir>` and not in
`$XDG_RUNTIME_DIR/comline/trace/`. It should be on a filesystem in memory, such as
`/dev/shm`.

```bash
comline trace run -- cargo run
comline --path ../api trace run -- ./server --port 8080
comline --plain trace run -- ./client 2> calls.log
```

Exits with the command's code, or 128 and the signal's number when it was killed.
`127` when there's no such command, `126` when it can't be started, and `2` on other
systems.

### `comline trace watch`

```
comline trace watch [<process>] [--directory <dir>]
```

Show what a process does on its Comline connections while it runs: each call as it
happens, how often each is made, how long it takes and what fails. 64-bit Linux
only, for now.

The process has to record, which a Rust program does when it's started with
`COMLINE_TRACE=1`:

- **In a debug build, by itself.** Its code has to be generated by `comline/rust` 0.3.0
  or later. A connection that's given another observer doesn't record.
- **In a release build, on each connection that's given `FromEnv`,** which costs next to
  nothing when nobody asks for a trace:

  ```rust
  use comline_runtime::observe::FromEnv;

  builder(transport).observer(FromEnv::new())
  ```

  With an observer of its own, a connection can have both: `.observer((mine, FromEnv::new()))`.

It only writes to memory that it shares, under `$XDG_RUNTIME_DIR/comline/trace/`.
Everything else happens in `comline`, so watching doesn't slow it down.

A program goes by its executable's file name. Where that says little, as `server`
does, `COMLINE_TRACE_NAME=shop` gives it another.

```
shop-server · process 4242 · running · 3 connections

  CALL                      RATE      p50      p99  ERRORS  FAILED
  Orders.place  served    120 /s   310 us   2.1 ms       0       0
  Orders.find   served     48 /s    90 us   400 us       0       2
  rates and times are of the last 10 seconds

  12:04:31.207  #3    served  Orders.find       request 42     94 us  ok
  12:04:31.209  #1    served  Orders.place      request 43    1.9 ms  its handler panicked
```

- **`sent` or `served`** says whether the process made the call or answered it. A
  call's time is until its reply arrived, or until it was handled.
- **ERRORS** counts the errors a schema declares, **FAILED** everything else that
  went wrong. Both count from when the watching started, and from what was still
  there of the time before.
- **`#3`** is the connection, by the process's own number for it.

Which process:

- With no `<process>`, the one that records, or the first to start. When it ends,
  `comline` waits for the same program to start again, so it can stay open while you
  rebuild. Ctrl-C stops it.
- With an id, that process, until it ends. A process that was killed leaves its
  trace, and its id shows the last of what it recorded. Newer processes remove all
  but the three newest of those of each program.
- `--directory <dir>`: a process that records there, and not in the usual place. A
  system service has no runtime directory, so it's given one: with
  `COMLINE_TRACE=/run/shop`, `--directory /run/shop` finds it. Only the user a service
  runs as can read what it records.

What `FromEnv` records goes to one trace for the whole process. A program that opens a
`LiveTrace` itself, for settings of its own, can have several. They're shown as one,
those it opens later included. Of a process that was killed, each is shown by
itself: others can have had the same id.

**Names** come from the package here, `--path`'s or `--config`'s: from its working
tree, or the version in its history that the process was built with. A trace has only
a digest of its schemas, and only schemas with the same digest are used. Without
them, calls are shown by their numbers (`protocol 2 function 5`).

**When it can't keep up** it goes on from the oldest record that's still there, and
says how much it missed. Calls that were in that part aren't counted.

Off a terminal, or with `--plain`, it prints a line for each call from now on, and
the table at the end, on stdout:

```bash
comline trace watch
comline --path ../api trace watch 4242
comline --plain trace watch 4242 > calls.log
```

Exits `2` when the process has no trace, when there are several to choose from (it
lists them), and on other systems.

### `comline trace serve`

```
comline trace serve [--listen <address>] [--package <dir>]... [--directory <dir>]
```

Offer what programs do on their Comline connections to
[Prometheus](https://prometheus.io), at `/metrics`. One `serve` follows every
process of this user that [records](#comline-trace-watch), those that start later
included. The processes themselves open no port and add nothing up. 64-bit Linux
only, for now.

- `--listen <address>`: where to listen, `127.0.0.1:10070` unless given. Anyone who
  can reach the address can read the metrics, so it's this machine only by default.
- `--package <dir>`: a package to take names from, for each that the programs were
  built with. Without any, the package here. As in `watch`, only schemas with the
  digest in the trace are used; otherwise the labels are numbers.
- `--directory <dir>`: follow the processes that record there, as in `watch`.

```yaml
# prometheus.yml
scrape_configs:
  - job_name: comline
    static_configs:
      - targets: ["127.0.0.1:10070"]
```

| Metric | Labels beside `program` | |
|---|---|---|
| `comline_calls_total` | `side`, `protocol`, `call`, `outcome` | calls that ended: `ok`, `one_way`, `error` (one the schema declares) or `failed` |
| `comline_call_duration_seconds` | `side`, `protocol`, `call` | a histogram, from 10 us to 10 s; none for one-way calls that were sent |
| `comline_processes`, `comline_connections` | | those there are now |
| `comline_calls_started_total`, `comline_replies_received_total`, `comline_calls_unanswered_total`, `comline_requests_received_total`, `comline_requests_recovered_total` | | what the programs counted themselves |
| `comline_frames_total`, `comline_frame_bytes_total` | `direction` | |
| `comline_frames_refused_total`, `comline_handshakes_failed_total`, `comline_transport_failures_total` | | connections in trouble |
| `comline_trace_missed_bytes_total` | | records that were gone before they were read |
| `comline_trace_skipped_records_total`, `comline_trace_undescribed_connections_total`, `comline_trace_unreadable_sections_total` | | what else the trace didn't hold |

- **`side`** is `sent` for calls the program made, `served` for those it answered.
- **No label is a process, a connection or a request.** Each would be a new series
  in Prometheus, and they never stop coming. The processes of one program are added
  up, and one that ended still counts.
- **What was missed isn't in the first two.** The counters the programs keep
  themselves stay exact, so the difference shows.
- **What calls carry is never shown.**

It runs until Ctrl-C. Exits `1` when it can't listen there, `2` on other systems.

### `comline trace dashboard`

```
comline trace dashboard
```

Print a [Grafana](https://grafana.com) dashboard for these metrics, as JSON: calls,
failures and latencies by function, connections, and what was missed. Import it in
Grafana and pick the Prometheus that collects them.

```bash
comline trace dashboard > comline.json
```

### `comline completions`

```
comline completions <shell>
```

Print a completion script for `<shell>` to **stdout**. Supported: `bash`, `zsh`,
`fish`, `powershell`, `elvish`.

```bash
comline completions bash > /etc/bash_completion.d/comline
comline completions fish > ~/.config/fish/completions/comline.fish
comline completions zsh  > ~/.zfunc/_comline
```

## Global flags

| flag | effect |
|---|---|
| `-p`, `--path <DIR>` | Run against `<DIR>` instead of the current directory. Headers echo it back (`Building package (in <DIR>/)`). |
| `--config <FILE>` | Read this `comline.toml`, whatever it's named, instead of the nearest one ([`comline config`](#comline-config)). For the commands that read one; conflicts with `--path`. |
| `-v`, `-vv`, `-vvv` | Raise log verbosity. Default shows only warnings and errors from `comline-core`; `-v` adds info, `-vv` debug, `-vvv` trace. |
| `-q`, `--quiet` | Silence all progress output; only errors are printed. Conflicts with `-v`. |
| `--plain` | Plain output: no color, no leading symbols (`•` / `✓`), no emoji in the changelog, no spinner. For log files and CI. |

`RUST_LOG` overrides the verbosity flags entirely if set (standard
`tracing_subscriber` syntax, e.g. `RUST_LOG=comline_core=debug`).

## Output and exit codes

- **stderr** carries all human-facing output: progress steps, the changelog,
  warnings, errors, and `-v` diagnostics.
- **stdout** is reserved for what a command is asked for, such as
  `comline completions`' script or `comline trace watch`'s calls, so
  `comline completions fish | source` and similar pipelines are clean.
- Color is applied through `anstream`: it is stripped automatically when stderr
  is not a terminal or when `NO_COLOR` is set. `--plain` also drops the leading
  symbols and changelog emoji, not just color.
- The progress spinner is shown only on an interactive terminal, and is
  suppressed under `-v` (so it doesn't fight the log output), `--quiet` and
  `--plain`.

Exit codes are stable for scripting and CI:

| code | meaning |
|---|---|
| `0` | success |
| `1` | the command ran but failed — invalid schema, unresolved `diff` argument, a generator or filesystem error |
| `2` | a precondition was not met — the directory is not a Comline package, nothing has been built yet, `store reset` or `store prune` was not confirmed, a [generator](#comline-component) is needed and not installed, or the store in `.comline/` can't be used as it is (see [`comline store`](#comline-store)). `clap` also exits `2` for usage errors. `comline store migrate --check` uses `2` for "would migrate" and `3` for "would be refused". |
| other | [`comline trace run`](#comline-trace-run) ends with the code of the command it ran |

```bash
if ! comline package check --quiet; then
  echo "schemas are invalid" >&2
  exit 1
fi
```

## Watch mode

`comline package build --watch` and `comline generation --watch` run the action once, then
re-run it whenever a file under `src/` changes or `config.idp` / `comline.toml`
is modified
(300 ms debounce). A failing run is reported but does **not** stop the loop —
fix the error and save again. Press Ctrl-C to exit.

```bash
comline generation --watch --target rust
```

## Shell completions and man pages

Two paths, for two audiences:

- **Users**: `comline completions <shell>` (above) prints a script on demand.
- **Packagers**: every build also writes, into the crate's `OUT_DIR`:
  - `man/comline.1`, and one page per command and subcommand
    (`man/comline-package-build.1`)
  - `completions/comline.{bash,zsh,fish,elv}` and `_comline` for PowerShell

  After `cargo build`, find them under
  `target/<profile>/build/comline-*/out/{man,completions}/`.

## Editor and pre-commit integration

Use `comline package check` — it validates without writing to `.comline/` or
bumping the version, so it is safe to run on every save or in a hook.

```sh
# .git/hooks/pre-commit
#!/bin/sh
comline fmt --check --quiet && exec comline package check --quiet
```

`comline fmt --check` writes nothing either; the language server formats with
the same formatter and configuration.
