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
comline new my-api          # scaffold a project
cd my-api
comline build               # compile + freeze version 0.1.0-dev.1
comline generation         # write generated code for each configured target
```

## Commands

| Command | What it does |
|---|---|
| `comline new <name> [--git]` | Scaffold `<name>/` with `config.idp`, `comline.toml`, `src/main.ids` and a `.gitignore`. `--git` also runs `git init`. |
| `comline deps add <dir>` / `comline deps add --git <uri> --commit <sha> --version <v>` | Add a dependency to `config.idp`, named by its own `congregation`: resolved first (a git pin is fetched), then written with its content `hash` pinned. `--no-hash` skips the pin. |
| `comline deps pin <name> [--commit <sha> --version <v>]` | Re-pin a dependency's `hash` to the content it has now (after it changed on purpose), resolving it first. With `--commit`/`--version`, moves a git dependency to another commit at the same time. |
| `comline deps list [--json]` | List the declared dependencies: source, pin and what's accepted. Reads only `config.idp`; nothing is fetched or written. |
| `comline deps remove <name> [--dry-run]` | Remove a dependency from `config.idp`; refused, listing each use, while a schema still imports it. |
| `comline check` | Parse, resolve and validate every schema. No `.comline/` writes (beyond fetching git dependencies), no version bump — safe for editors, hooks and CI. |
| `comline fmt [PATH...] [--check] [--print-config] [--explain]` | Format `.ids` schemas and `.idp` configs in place (the whole project by default), with the nearest `format.idf` or `comline-format.kdl` above each file. `--check` writes nothing and exits `1` if a file isn't formatted. |
| `comline build [--release] [--watch]` | Compile, validate, and freeze a new immutable version into `.comline/`. Prints the changelog and the version bump. |
| `comline generation [--target <lang>] [--out <dir>] [--layout <tpl>] [--mode <m>] [--watch]` | Validate (no freeze), then write generated code. Output location/layout come from `comline.toml` `[generate]`; targets from there or `config.idp`. `gen` is short for `generation`. |
| `comline diff <old> <new>` | Show the schema changes between two built versions. Each argument is a version (`0.2.0`), a commit hash, or `HEAD` (the default for `<new>`). |
| `comline conformance --impl <cmd> [--wire <name>] [--corpus <dir>]` | Run a wire profile's implementation (a process speaking the conformance ops protocol) against the vectors its package ships beside each profile (`profiles/x.json` → `profiles/x.vectors.json`). Reports proven facts and failed cases with byte diffs; exits `1` on any failure. |
| `comline generation clean [--dry-run] [--target <lang>]` | Remove the `generation` output (the output root, or the individual files), or just one language's with `--target`. Leaves `.comline/` alone. |
| `comline reset [--force] [--dry-run]` | Discard the version history: delete `.comline/` and generated code. Asks for confirmation on a terminal; needs `--force` otherwise. No undo — the next build restarts at `0.1.0-dev.1`. |
| `comline store status` | Show the store's IR format, its versions, whether it needs migrating, and the backups beside it. Reads only. |
| `comline store migrate [--check] [--assume-format N] [--map FILE] [--restart]` | Migrate `.comline/` to the format this comline writes. The old store is kept as `.comline.format-N.bak/`. `--check` writes nothing and exits `0` (nothing to do), `2` (would migrate) or `3` (would be refused). |
| `comline store verify` | Check every object, reference and version of the store. Reads only. |
| `comline store prune [--force]` | Remove the backups a migration or a reset left, once the store that replaced them verifies. Lists them and asks on a terminal; needs `--force` otherwise. |
| `comline store reset [--force]` | Move `.comline/` aside to a backup and start a new history at the next build. Deletes nothing. Asks on a terminal; needs `--force` otherwise. |
| `comline completions <shell>` | Print a shell completion script to stdout. |

Global flags: `--path <dir>` to run outside the current directory, `-v`/`-vv` for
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

`comline diff` runs that same comparison between any two stored versions on
demand.

## Exit codes

| code | meaning |
|---|---|
| `0` | success |
| `1` | the command ran but failed |
| `2` | a precondition was not met (not a Comline project, nothing built yet, `reset` not confirmed, a store `build` can't use as it is) or a usage error. `comline store migrate --check` also exits `2` for "would migrate" and `3` for "would be refused" |

## Development

```bash
rustup target add wasm32-wasip1   # the external-generator tests build a .wasm generator
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

Cargo features: `gen-rust` and `gen-typescript` compile in the built-in
generators, and `gen-wasm` runs external `.wasm` generators under wasmtime
(`generator = "<path>"` on a `[[generate.target]]`, see [docs/cli.md](docs/cli.md)).
All three are on by default.

Man pages and completion scripts for all shells are generated into `OUT_DIR`
(`target/.../build/comline-*/out/{man,completions}/`) on every build.

## License

The `comline` CLI is licensed under the **GNU General Public License v3.0 only**
([LICENSE](LICENSE) or <https://www.gnu.org/licenses/gpl-3.0.html>) — it links
`comline-core` and the code generators, which are GPL.

Copyleft covers the *toolchain*, not what you build with it. Running `comline
generation` no more licenses your project than compiling it with GCC does; the
code it emits is yours and links only `comline-runtime` (MPL-2.0). See
[`design/licensing.md`](https://github.com/ComlineProject/docs) for the
rationale and per-repo split.

### Contribution

Unless you state otherwise, any contribution you submit for inclusion is
licensed GPL-3.0-only, without additional terms.
