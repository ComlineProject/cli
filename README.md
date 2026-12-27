# comline

The command-line interface for [Comline](https://github.com/ComlineProject) —
build, validate, diff and generate code from Comline schemas.

> Comline is in early development. The schema language and CLI surface may still
> change between versions.

## Install

`comline` is not published to crates.io yet. Build it from this repository:

```bash
git clone https://github.com/ComlineProject/cli
cd cli
cargo install --path .
```

## Quick start

```bash
comline package new my-api  # scaffold a package
cd my-api
comline package build       # compile + freeze version 0.1.0-dev.1
comline generation          # write generated code for each configured target
```

The generators aren't part of `comline`. The first command that needs one offers to
install it; in CI, install it first with `comline component add comline/rust`.

## Commands

| Command | What it does |
|---|---|
| `comline package new <name> [--git]` | Scaffold `<name>/` with `config.idp`, `comline.toml`, `src/greeting.ids` and a `.gitignore`. `--git` also runs `git init`. |
| `comline package init [--name <name>] [--git]` | Make the current directory a package: what `package new` writes, without overwriting anything that exists. `--git` runs `git init` unless it is already inside a repository. |
| `comline package check` | Parse, resolve and validate every schema. No `.comline/` writes (beyond fetching git dependencies), no version bump — safe for editors, hooks and CI. |
| `comline package build [--watch]` | Compile, validate, and freeze a new immutable version into `.comline/`. Prints the changelog and the version bump. |
| `comline package release [1.0] [--raise <level> --reason <text>]` | Release the builds since the last release as a version, bumped by the largest change since then. `--raise` releases a higher bump, with a reason. `1.0` makes a 0.x package stable. |
| `comline config init [--package <dir> \| --git <uri> --commit <sha>]` | Write a `comline.toml`: in a package, its default one; elsewhere, a consumer's naming the package it generates (`package = "../api"`, or `{ git, commit }` for a package in a git repository, fetched first), from the flags or asked for on a terminal. Refused if one exists. |
| `comline config show` / `comline config check` | Show which `comline.toml` a run here reads and what it resolves to; check that it parses and resolves against its package. |
| `comline deps add <dir>` / `comline deps add --git <uri> --commit <sha> --version <v>` | Add a dependency to `config.idp`, named by its own `congregation`: resolved first (a git pin is fetched), then written with its content `hash` pinned. `--no-hash` skips the pin. |
| `comline deps pin <name> [--commit <sha> --version <v>]` | Re-pin a dependency's `hash` to the content it has now (after it changed on purpose), resolving it first. With `--commit`/`--version`, moves a git dependency to another commit at the same time. |
| `comline deps list [--json]` | List the declared dependencies: source, pin and what's accepted. Reads only `config.idp`; nothing is fetched or written. |
| `comline deps remove <name> [--dry-run]` | Remove a dependency from `config.idp`; refused, listing each use, while a schema still imports it. |
| `comline fmt [PATH...] [--check] [--print-config] [--explain]` | Format `.ids` schemas and `.idp` configs in place (the whole package by default), with the nearest `format.idf` or `comline-format.kdl` above each file. `--check` writes nothing and exits `1` if a file isn't formatted. |
| `comline store status` | Show the store's IR format, its versions, whether it needs migrating, and the backups beside it. Reads only. |
| `comline store migrate [--check] [--assume-format N] [--map FILE] [--restart]` | Migrate `.comline/` to the format this comline writes. The old store is kept as `.comline.format-N.bak/`. `--check` writes nothing and exits `0` (nothing to do), `2` (would migrate) or `3` (would be refused). |
| `comline store verify` | Check every object, reference and version of the store. Reads only. |
| `comline store prune [--force]` | Remove the backups a migration or a reset left, once the store that replaced them verifies, and the old `.comline/deps-cache/`. Lists them and asks on a terminal; needs `--force` otherwise. |
| `comline store reset [--force]` | Move `.comline/` aside to a backup and start a new history at the next build. Deletes nothing; `store prune` afterwards deletes the history for good. Asks on a terminal; needs `--force` otherwise. |
| `comline store diff <old> [<new>]` | Show the schema changes between two built versions. Each argument is a version (`0.2.0`), a commit hash, or `HEAD` (the default for `<new>`). |
| `comline cache dir` / `comline cache clean` | Print where the shared cache git dependencies are fetched into is (`COMLINE_CACHE`, else the platform's cache directory), or empty it. |
| `comline component add <name>` / `comline component add <file>` | Download and install a generator, like `comline/rust` (`--from <repository>` for one that isn't Comline's own), or install one from a file. `--symbols` adds its debug symbols. `generation` and `doc` then use Comline's own by default, and anyone's where `comline.toml` names it. |
| `comline component update [<name>]` | Install the newest release of every installed component, or of one. The older version stays until it's removed. |
| `comline component trust <name>` / `comline component untrust <name\|path>` | A component that isn't Comline's own is unsafe: nothing uses it until you trust that exact version, here or when you're first asked. `untrust` takes it back, for a program that a project names by its path too. `--allow-unsafe <name>` on `generation` and `doc` uses it for one command. |
| `comline component link <file> --name <name>` / `comline component unlink <name>` | Use a generator you build from its build folder, as you last built it, with no question. |
| `comline component list [--json]` / `comline component remove <name> [--version <v>]` | List the installed components, or remove one with its debug symbols. |
| `comline generation [--target <lang>] [--out <dir>] [--layout <tpl>] [--mode <m>] [--watch]` | Validate (no freeze), then write generated code. Output location/layout come from `comline.toml` `[generate]`; targets from there or `config.idp`. `gen` is short for `generation`. A generator that `comline.toml` names by its path is asked about once per project before it runs; `--allow-unsafe <path>` allows it for one command, as in CI. |
| `comline generation clean [--dry-run] [--target <lang>]` | Remove the `generation` output (the output root, or the individual files), or just one language's with `--target`. Leaves `.comline/` alone. |
| `comline generation pin [--target <lang>] [--generator <name>[@<version>]] [--dry-run]` | Run the installed generators over the package, writing nothing, then name each in `config.idp` as the one its language was proven with: name, version and hash. A package can't name a linked build. |
| `comline conformance --impl <cmd> [--wire <name>] [--corpus <dir>]` | Run a wire profile's implementation (a process speaking the conformance ops protocol) against the vectors its package ships beside each profile (`profiles/x.json` → `profiles/x.vectors.json`). Reports proven facts and failed cases with byte diffs; exits `1` on any failure. |
| `comline trace run -- <command>` | Run a command, and show the calls it makes and answers from the first one on, below what it prints. Follows what the command starts too, so `cargo run` works. 64-bit Linux only, for now. |
| `comline trace watch [<process>] [--directory <dir>]` | Show a running process's calls as they happen, with their rates, latencies and failures, named from the package's schemas. The process only writes to memory it shares. 64-bit Linux only, for now. |
| `comline trace serve [--listen <address>] [--package <dir>] [--directory <dir>]` | Offer what every recording process does to Prometheus, at `/metrics`: calls by outcome, latencies, connections and failures. `comline trace dashboard` prints a Grafana dashboard for it. |
| `comline completions <shell>` | Print a shell completion script to stdout. |

`pkg` is short for `package`, `cfg` for `config` and `gen` for `generation`.

Commands that read `comline.toml` (`generation`, `doc`, `inspect`, `deps list`,
`config`) find the nearest one walking up, and follow its `package`, so a
consumer's directory generates the package it names into its own tree.

Global flags: `--path <dir>` to run outside the current directory, `--config
<file>` to read a given `comline.toml`, `-v`/`-vv` for
more log detail, `-q`/`--quiet` to silence everything but errors.

See [`docs/cli.md`](docs/cli.md) for the full guide — every command and flag, the
versioning model, output and exit codes, watch mode, and packaging.

## Versioning model

Comline stores every build as an immutable commit in an append-only chain under
`.comline/` (content-addressable, git-inspired). Each `build` compares the new
schemas against the previous version and bumps automatically:

- **major** — a breaking change (removed/retyped field, removed variant, …)
- **minor** — a new feature (added struct/enum/variant/field, …)
- **patch** — a modification (field made optional, docstring change, …)

`comline store diff` runs that same comparison between any two stored versions on
demand.

## Exit codes

| code | meaning |
|---|---|
| `0` | success |
| `1` | the command ran but failed |
| `2` | a precondition was not met (not a Comline package, nothing built yet, a `store reset` or `store prune` not confirmed, a store `build` can't use as it is) or a usage error. `comline store migrate --check` also exits `2` for "would migrate" and `3` for "would be refused" |

## Development

```bash
rustup target add wasm32-wasip1   # the tests build and install .wasm generators
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

The `gen-wasm` cargo feature, on by default, downloads generators and runs them in
wasmi. Without it, only a native executable that `comline.toml` names generates
(see [docs/cli.md](docs/cli.md)).

Man pages and completion scripts for all shells are generated into `OUT_DIR`
(`target/.../build/comline-*/out/{man,completions}/`) on every build.

## License

The `comline` CLI is licensed under the **GNU General Public License v3.0 only**
([LICENSE](LICENSE) or <https://www.gnu.org/licenses/gpl-3.0.html>) — it links
`comline-core`, which is GPL. So are the code generators it installs.

Copyleft covers the *toolchain*, not what you build with it. Running `comline
generation` no more licenses your project than compiling it with GCC does; the
code it emits is yours and links only `comline-runtime` (MPL-2.0). See
[`design/licensing.md`](https://github.com/ComlineProject/docs) for the
rationale and per-repo split.

### Contribution

Unless you state otherwise, any contribution you submit for inclusion is
licensed GPL-3.0-only, without additional terms.
