//! Command-line surface for `comline`.
//!
//! This module is intentionally self-contained (only `clap`, `clap_complete` and
//! `std`) so that `build.rs` can `#[path]`-include it to generate man pages and
//! shell completions from the exact same definitions the binary uses.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use clap_complete::Shell;

#[derive(Parser, Debug)]
#[command(
    name = "comline",
    version,
    about = "Build, validate, diff and generate code from Comline schemas",
    long_about = None,
)]
pub struct Cli {
    /// Run against this directory instead of the current one
    #[arg(short, long, global = true, value_name = "DIR")]
    pub path: Option<PathBuf>,

    /// Read this comline.toml instead of the nearest one, whatever it's
    /// named (`generation`, `doc`, `inspect`, `deps list`, `config`)
    #[arg(long, global = true, value_name = "FILE", conflicts_with = "path")]
    pub config: Option<PathBuf>,

    /// Increase log verbosity (-v info, -vv debug, -vvv trace); surfaces comline-core diagnostics
    #[arg(
        short,
        long,
        global = true,
        action = clap::ArgAction::Count,
        conflicts_with = "quiet",
    )]
    pub verbose: u8,

    /// Silence progress output; only errors are printed
    #[arg(short, long, global = true)]
    pub quiet: bool,

    /// Plain output: no color, no symbols, no progress animation (for logs / CI)
    #[arg(long, global = true)]
    pub plain: bool,

    #[command(subcommand)]
    pub command: Commands,
}

/// The headings `comline --help` lists the commands under, in order. clap
/// has no heading per subcommand (`help_heading` is for arguments), so
/// [`command`] writes the commands section of the help from this.
pub const COMMAND_GROUPS: &[(&str, &[&str])] = &[
    ("Package", &["package", "deps", "fix", "fmt"]),
    ("Config", &["config"]),
    ("Store", &["store", "cache"]),
    ("Generation", &["generation", "doc", "inspect"]),
    (
        "Tooling",
        &[
            "component",
            "targets",
            "conformance",
            "trace",
            "completions",
            "help",
        ],
    ),
];

/// [`Cli`]'s command, its `--help` listing the commands under
/// [`COMMAND_GROUPS`]' headings, styled the way clap styles its own.
pub fn command() -> clap::Command {
    let command = <Cli as clap::CommandFactory>::command();
    // Built only to see the `help` subcommand clap adds.
    let mut built = command.clone();
    built.build();

    let styles = built.get_styles();
    let (header, literal) = (styles.get_header(), styles.get_literal());
    let (context, value) = (styles.get_context(), styles.get_context_value());
    let width = COMMAND_GROUPS
        .iter()
        .flat_map(|(_, names)| names.iter())
        .map(|name| name.len())
        .max()
        .unwrap_or(0);

    let mut groups = String::new();
    for (heading, names) in COMMAND_GROUPS {
        groups.push_str(&format!("{header}{heading}:{header:#}\n"));
        for name in *names {
            let sub = built
                .find_subcommand(name)
                .unwrap_or_else(|| panic!("`{name}` in COMMAND_GROUPS isn't a command"));
            let about = sub.get_about().map(|a| a.to_string()).unwrap_or_default();
            let aliases: Vec<String> = sub
                .get_visible_aliases()
                .map(|alias| format!("{value}{alias}{value:#}"))
                .collect();
            let aliases = if aliases.is_empty() {
                String::new()
            } else {
                format!(
                    " {context}[aliases: {context:#}{}{context}]{context:#}",
                    aliases.join(", ")
                )
            };
            groups.push_str(&format!(
                "  {literal}{name:width$}{literal:#}  {about}{aliases}\n"
            ));
        }
        groups.push('\n');
    }

    command.help_template(format!(
        "{{before-help}}{{about-with-newline}}\n{{usage-heading}} {{usage}}\n\n{groups}\
         {header}Options:{header:#}\n{{options}}{{after-help}}"
    ))
}

/// How far `comline package release --raise` goes.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum ReleaseLevel {
    Patch,
    Minor,
    Major,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Create, build, check and release the package
    #[command(
        visible_alias = "pkg",
        long_about = "\
Create a package (`new` in a new directory, `init` in this one), compile it \
into a new build, check it without recording anything, and release its builds \
as a version.

Examples:
  comline package new greeter
  comline package init
  comline package build
  comline package check
  comline package release"
    )]
    Package {
        #[command(subcommand)]
        command: PackageCommand,
    },

    /// Write, show and check the `comline.toml` that says where and how code is generated
    #[command(
        visible_alias = "cfg",
        long_about = "\
`comline.toml` says where `comline generation` writes code and how, and sets \
the `[doc]` defaults. `config.idp` says which languages the package can be \
generated as; this file belongs to whoever generates it.

A package's own `comline.toml` configures it. A consumer's names the package \
it generates (`package = \"../api\"`) and lives in the consumer's own tree. \
`generation`, `doc`, `inspect` and `deps list` read the nearest one, walking \
up from the current directory, or the one `--config` names.

Examples:
  comline config init
  comline config init --package ../api
  comline config show
  comline config check"
    )]
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },

    /// Apply the fixes the language asks for, or move to another edition
    #[command(long_about = "\
Apply the fixes Comline attaches to what it reports about the language: add a \
missing `specification_version` to `config.idp`, and replace each use of a \
keyword or type the package's edition deprecates or removes, when it has a \
replacement. A use without one is listed to change by hand.

With `--edition N`, the schemas are checked and fixed under edition N, and \
`config.idp` moves to it, unless N removes a word the schemas still use that \
has no replacement. Moving to a new edition doesn't bump the version by \
itself; whatever it changes in the compiled schema does.

Examples:
  comline fix
  comline fix --dry-run
  comline fix --edition 2")]
    Fix {
        /// Move the package to this edition, fixing what it deprecates or removes
        #[arg(long, value_name = "N")]
        edition: Option<u8>,

        /// List the fixes without writing them
        #[arg(long)]
        dry_run: bool,
    },

    /// Format schemas and package configs
    #[command(long_about = "\
Format `.ids` schemas and `.idp` package configs in place: the package's \
`config.idp` and every schema below it, or the files and directories given. \
Hidden directories (`.comline/`, `.git/`), `target/` and `node_modules/` are \
skipped.

Each file is formatted with the nearest `format.idf` or `comline-format.kdl` \
above it, or the defaults without one. A file is written only when the result \
keeps its tokens and comments and formatting it again changes nothing; one \
that doesn't parse is reported and left alone.

`--check` writes nothing and fails (exit 1) when a file isn't formatted, for \
CI. `--print-config` shows the configuration and where each value comes from; \
`--explain` shows each place a rule or option of it gave way, and why.

Examples:
  comline fmt
  comline fmt --check
  comline fmt src/api.ids
  comline fmt --print-config")]
    Fmt {
        /// Files or directories to format (default: the whole package)
        #[arg(value_name = "PATH")]
        paths: Vec<std::path::PathBuf>,

        /// Write nothing; fail if a file isn't formatted
        #[arg(long, conflicts_with_all = ["print_config", "explain"])]
        check: bool,

        /// Show the configuration and where each value comes from
        #[arg(long, conflicts_with = "explain")]
        print_config: bool,

        /// Show where a rule or option of the configuration gave way, and why
        #[arg(long)]
        explain: bool,
    },

    /// Show what each protocol speaks on the wire and which guarantees it keeps
    #[command(long_about = "\
For each protocol, the format, envelope and handshake it resolves to, their \
parameters, and where each came from: the protocol's own `@envelope` or \
`@handshake`, the package's `wire.envelope` or `wire.handshake` in \
`config.idp`, or core's default. Then every guarantee (schema agreement, wire agreement, wire \
conformance, version honesty), held or given up, with the cause, the \
`@unverified` reason, and whether it has been accepted. One that is held because a \
custom format or envelope ships vectors says that no run of an implementation is \
recorded. A dependency's \
protocol is accepted by this package's `accept_unverified`; who accepts this \
package's own protocols isn't known here.

Like `package check`, this never writes to `.comline/`. `--json` prints the same as \
JSON.

Examples:
  comline inspect
  comline inspect --json")]
    Inspect {
        /// Print the report as JSON
        #[arg(long)]
        json: bool,
    },

    /// Write the package's documentation: Markdown pages, or the model as JSON
    #[command(long_about = "\
Write the package's documentation for every version: each release, each dev \
build and the unreleased working state (when it differs from the last build), \
each into `<out>/<format>/<version>/` (`unreleased/` for the working tree) with \
the changelog from the version before it. Per version: an index page, one page \
per module (its `//!` header, every unit with its `///` docs, fields, arguments \
and each protocol's wire summary) and a changelog page. Read-only: nothing is \
written to `.comline/`.

`markdown` (the default) writes pages and an mkdocs/zensical `nav.yml` per \
version, plus an `index.md` listing the versions. `html` writes a \
self-contained static site per version, with a version picker in its header, \
and at `<out>/html/` an `index.html` pointing at the latest version and a \
`compare.html` to compare versions; everything links relatively and opens \
straight from disk. `json` writes each version's documentation model \
(`model.json`) and an `index.json`.

A built version's folder is kept between runs while nothing it was rendered \
from changes (`<out>/<format>/.comline-doc.json` records why), so a run \
re-renders only the unreleased state and new versions. `--version` documents \
one built version alone (a version string, a commit hash or `HEAD`), and \
`--changelog-from` then adds a changelog from an earlier one. A built version \
keeps no source, so its protocols have no wire summary, and one built before \
headers were frozen has no `//!` headers; its pages say so.

`comline.toml`'s `[doc]` table sets the defaults: `out` (`docs/api`), \
`formats` (`[\"markdown\"]`), `versions` (`\"all\"`, or `{ last = N }`, \
`{ since = \"0.3.0\" }`, `{ releases_only = true }`), `renderer` (an external \
renderer, run like an external generator), `links` (dependency docs URLs) and \
`changelog_from`.

Examples:
  comline doc
  comline doc --format html,markdown
  comline doc --version 0.2.0 --changelog-from 0.1.0
  comline doc --format html --out site
  comline doc --format json
  comline doc --open
  comline doc open html")]
    Doc {
        /// Output directory; default from `[doc] out`, else `docs/api`
        #[arg(long, value_name = "DIR", global = true)]
        out: Option<std::path::PathBuf>,

        /// Document only this built version, into `<out>/<format>/<VERSION>/`
        #[arg(long = "version", value_name = "VERSION")]
        doc_version: Option<String>,

        /// With `--version`: add a changelog from this built version
        #[arg(long, value_name = "VERSION")]
        changelog_from: Option<String>,

        /// `markdown` (pages), `html` (a static site) or `json` (the model), repeatable or comma-separated; default from `[doc] formats`
        #[arg(long = "format", value_name = "FORMAT", value_delimiter = ',')]
        format: Vec<String>,

        /// After rendering, open the first format's index with the system's default handler (HTML honours `$BROWSER`)
        #[arg(long)]
        open: bool,

        /// Use the renderer at this path, or this component, though it isn't trusted, in this command only. Repeatable
        #[arg(long, value_name = "PATH|NAME")]
        allow_unsafe: Vec<String>,

        #[command(subcommand)]
        command: Option<DocCommand>,
    },

    /// Validate the package and write generated code for each configured target
    #[command(
        visible_alias = "gen",
        args_conflicts_with_subcommands = true,
        long_about = "\
Validate the package (no version bump, no `.comline/` write), then write \
generated code for each target.

It reads the nearest `comline.toml`, walking up from the current directory \
(or `--config`'s). A consumer's, which names its `package`, generates that \
package into the consumer's own tree; see `comline config`.

Every language `config.idp` declares under `code_generation.languages` is \
generated. A `[[generate.target]]` block in `comline.toml` configures one of \
them (where it lands, in what mode); a language with no block takes the \
`[generate]` defaults. Narrow the set with `[generate] only` for good, or \
`--target` for one run. Output location and layout live in `comline.toml`'s \
`[generate]` table. `--out` / `--layout` / \
`--mode` override one target and need `--target` when several are configured. \
Defaults: out `generated`, layout `{{language}}/{{namespace}}.{{ext}}`, mode \
`code` (`lib` emits a buildable package instead; `dylib` is not built yet).

The output root is for generated code only. It can't be the project's own \
directory or one above it, a package's `src/` or `.comline/`, or a directory in \
either.

Each target's files are drawn as a tree. `--list` prints them one per line instead, with the schema each came from. `--dry-run` writes nothing, and reports the same way.

Examples:
  comline generation
  comline gen --target rust --out ./bindings
  comline generation --dependency-config shared=../shared/comline.async.toml
  comline generation --watch
  comline generation clean
  comline generation pin"
    )]
    Generation {
        /// Only generate for this language (e.g. `rust`); default: every configured target
        #[arg(short, long, value_name = "LANG")]
        target: Option<String>,

        /// Output root for the selected target (overrides `comline.toml`)
        #[arg(short, long, value_name = "DIR")]
        out: Option<PathBuf>,

        /// Layout template for the selected target, e.g. `{{language}}/{{namespace}}.{{ext}}`
        #[arg(short, long, value_name = "TEMPLATE")]
        layout: Option<String>,

        /// Emit form for the selected target: `code` or `lib` (`dylib` is not built yet)
        #[arg(short, long, value_name = "MODE")]
        mode: Option<String>,

        /// Reference `comline_std` as its own package instead of inlining it
        /// (Rust only; the default in `lib` mode, and in `code` mode with
        /// `--dependencies link`; off otherwise)
        #[arg(long, conflicts_with = "no_external_std")]
        external_std: bool,

        /// Inline `std` into the generated output instead of referencing it
        #[arg(long)]
        no_external_std: bool,

        /// How the package's dependencies are generated: `inline` (the
        /// default: as modules of the package's own output) or `link` (each
        /// as its own package the output depends on: a path dependency's own
        /// crate when it generates one, otherwise one under `deps/`; Rust only)
        #[arg(long, value_name = "HOW")]
        dependencies: Option<String>,

        /// Generate a linked path dependency's own crate again when it's
        /// missing, edited or out of date, instead of failing
        #[arg(long)]
        generate_deps: bool,

        /// Generate a linked dependency as a file configuring it says,
        /// `<dependency>=<file.toml>` (from the current directory), wherever
        /// it is, and link what it generates. Repeatable; over a target's
        /// `[generate.target.dependency.<name>]`
        #[arg(
            long = "dependency-config",
            value_name = "DEPENDENCY=FILE",
            value_parser = parse_dependency_config
        )]
        dependency_configs: Vec<(String, String)>,

        /// Run `@validators` checks while decoding: `collect` (the default:
        /// fail with every failure) or `first` (fail with the first). Turning
        /// them off is written in comline.toml, with its reason:
        /// `validate_on_decode = { off = "why" }`
        #[arg(long, value_name = "WHEN")]
        validate_on_decode: Option<String>,

        /// Print what would be written, without writing anything
        #[arg(long)]
        dry_run: bool,

        /// List each file on its own line instead of drawing a tree
        #[arg(long)]
        list: bool,

        /// Regenerate automatically when a schema or `config.idp` changes
        #[arg(short, long)]
        watch: bool,

        /// Use the generator at this path, or this component, though it isn't trusted, in this command only. Repeatable
        #[arg(long, value_name = "PATH|NAME")]
        allow_unsafe: Vec<String>,

        #[command(subcommand)]
        command: Option<GenerationCommand>,
    },

    /// Look after the version history: diffs, format, migrations, backups
    #[command(long_about = "\
Look after `.comline/`, the package's version history: compare its versions, \
and keep it usable when the IR format it is stored in changes. A store is migrated from the format it is stamped with to \
the one this comline writes, in memory first and then beside the old store, \
which is kept as `.comline.format-N.bak/` until `comline store prune`.

Nothing is deleted or changed unless you run the command that does it: \
`package build` and `package release` stop on a store they can't use as it is and name the command \
that fixes it. On a terminal they ask whether to run `comline store migrate`, \
and do nothing without a yes. There is no flag or variable that makes any \
command migrate or reset by itself.

Examples:
  comline store status
  comline store migrate --check
  comline store migrate
  comline store verify
  comline store prune
  comline store reset
  comline store diff 0.1.0 0.2.0")]
    Store {
        #[command(subcommand)]
        command: StoreCommand,
    },

    /// Show or clean the cache git dependencies are fetched into
    #[command(long_about = "\
Git dependencies, and packages a `comline.toml` names by a git commit, are \
fetched into one cache shared by every package and consumer on this machine: \
`COMLINE_CACHE` when it's set, else `comline` in the platform's cache \
directory (`~/.cache` on Linux, `~/Library/Caches` on macOS, `%LOCALAPPDATA%` \
on Windows). A pinned commit is fetched once, whoever asks for it.

Examples:
  comline cache dir
  comline cache clean")]
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
    },

    /// Manage the installed generators and documentation renderers
    #[command(long_about = "\
Install, update, trust and link components: generators and documentation renderers, each a \
`.wasm` with a name, a version and a hash. They're kept in one place for every \
package on this machine: `COMLINE_COMPONENTS` when it's set, else \
`comline/components` in the platform's data directory (`~/.local/share` on Linux, \
`~/Library/Application Support` on macOS, `%LOCALAPPDATA%` on Windows).

Comline's own generators are used wherever none is named; no generator is built in. \
Anyone else's are used where `comline.toml` names them, like \
`generator = { name = \"acme/go\" }`, or for a language Comline has no generator for.

Examples:
  comline component add comline/rust
  comline component list
  comline component link target/gen.wasm --name me/go
  comline component remove comline/rust")]
    Component {
        #[command(subcommand)]
        command: ComponentCommand,
    },

    /// Manage the package's dependencies
    #[command(long_about = "\
Declare, resolve, pin, accept, list and remove the other Comline packages this \
one depends on, recorded in `config.idp`'s `dependencies` block. The commands that \
write change only the affected entry; the rest of `config.idp` is left as written.

Examples:
  comline deps add ../shared-types
  comline deps accept billing
  comline deps pin shared_types
  comline deps list
  comline deps remove shared_types")]
    Deps {
        #[command(subcommand)]
        command: DepsCommand,
    },

    /// Run a wire profile's implementation against its vectors
    #[command(long_about = "\
Run an implementation of the package's wire profiles against the vectors they \
ship, the way the official runtimes are proven against the official corpus. \
Each wire profile declared under `wire.declares` in config.idp ships its \
vectors beside its profile: `profiles/lines.json` has `profiles/lines.vectors.json`, \
in the conformance corpus's case format.

The implementation is a process speaking the conformance ops protocol (as \
`comline-reference` does): request lines on stdin, a reply line each on \
stdout, exit when stdin ends. It runs once, with a cleared environment, a \
time limit and an output cap. The report says which profile facts are \
proven and which cases failed, with byte diffs; the exit code is 1 on any \
failure. `--json` prints the same report as JSON on stdout instead \
(`format`, `implementation`, `wire`, `totals`, `verdict`).

`--corpus` runs a copy of ComlineProject/specification (`profiles/`, \
`vectors/`) instead, for the official wire profiles.

Examples:
  comline conformance --impl ./target/release/acme-lines-conformance
  comline conformance --impl \"node conformance.js\" --wire com.acme.lines@1
  comline conformance --impl comline-reference --corpus specification --wire comline.packed@1
  comline conformance --impl ./target/release/acme-lines-conformance --json")]
    Conformance {
        /// The implementation's command line: a program and its arguments, split on whitespace
        #[arg(long = "impl", value_name = "COMMAND")]
        implementation: String,

        /// Only this wire profile (repeatable); default: every wire profile the package declares
        #[arg(long, value_name = "NAME")]
        wire: Vec<String>,

        /// Run a runtime-style corpus directory (profiles/, vectors/) instead of the package's wire profiles
        #[arg(long, value_name = "DIR")]
        corpus: Option<PathBuf>,

        /// Seconds the implementation may take for every case together [default: 60]
        #[arg(long, value_name = "SECS")]
        timeout: Option<u64>,

        /// Print the report as JSON on stdout (same exit code)
        #[arg(long)]
        json: bool,
    },

    /// Follow what a running process does on its Comline connections
    #[command(long_about = "\
Read what a process on this machine records of its connections, while it runs. \
The process only writes to memory it shares. Finding names, adding up and \
showing are done here, and never slow it down.

It has to record. A Rust program does when it's started by `comline trace run`, or \
with `COMLINE_TRACE=1`: in a debug build by itself, if its code was generated by \
`comline/rust` 0.3.0 or later, and in a release build on each connection that's \
given the observer `FromEnv` (`comline_runtime::observe`).

A program goes by its executable's file name, or by what it or `COMLINE_TRACE_NAME` \
says.

Examples:
  comline trace run -- cargo run
  comline trace watch
  comline trace watch 4242
  comline trace serve
  comline trace dashboard > comline.json")]
    Trace {
        #[command(subcommand)]
        command: TraceCommand,
    },

    /// Print a shell completion script to stdout
    #[command(long_about = "\
Write a completion script for the given shell to stdout.

Examples:
  comline completions bash > /etc/bash_completion.d/comline
  comline completions fish > ~/.config/fish/completions/comline.fish")]
    Completions {
        /// Shell to generate completions for
        #[arg(value_enum)]
        shell: Shell,
    },

    /// Print every language#version the installed generators can generate, to stdout
    #[command(long_about = "\
Print one line per language that an installed generator can generate: \
its `language#version` token, the syntax `config.idp`'s \
`code_generation.languages` expects, then in parentheses the versions it \
handles. A `comline.toml` target's `language` and `lang_version` take the \
same values. The version in the token is the lowest; a declared version is a \
minimum, so any later one it handles works too. Ignores `--path`: this \
reflects what's installed, not any particular package.

With `--features`, also what each generator implements, feature by feature: \
supported, partial, ignored (generated without it) or unsupported (refused), \
each claim proven by the generators' conformance suite. `--json` prints the \
same as JSON.

Examples:
  comline targets
  comline targets | grep '^rust#'
  comline targets | cut -d' ' -f1
  comline targets --features
  comline targets --features --json")]
    Targets {
        /// Also list what each generator supports, feature by feature
        #[arg(long)]
        features: bool,
        /// With `--features`: print it as JSON
        #[arg(long, requires = "features")]
        json: bool,
    },
}

/// `comline package <subcommand>`.
#[derive(Debug, clap::Subcommand)]
pub enum PackageCommand {
    /// Create a new Comline package in a new directory
    #[command(long_about = "\
Create NAME/ with a `config.idp`, a schema to start from in `src/`, a \
`comline.toml` and a `.gitignore`. The package is named after the directory, \
with each character a Comline name can't hold replaced by `_`.

Examples:
  comline package new greeter
  comline package new greeter --git")]
    New {
        /// Package name; also the directory that gets created
        name: String,

        /// Also run `git init` inside the new package
        #[arg(long)]
        git: bool,
    },

    /// Make the current directory a Comline package
    #[command(long_about = "\
Write what `comline package new` creates into this directory: a \
`config.idp`, a schema to start from in `src/`, a `comline.toml` and a \
`.gitignore`. The package is named after the directory unless `--name` says \
otherwise. A directory that already has a `config.idp` is refused, and \
nothing that exists is overwritten: an existing `src/`, `comline.toml` or \
`.gitignore` is left as it is, and the output says so.

Examples:
  comline package init
  comline package init --name greeter --git")]
    Init {
        /// Package name; default: the directory's name
        #[arg(long)]
        name: Option<String>,

        /// Also run `git init`, unless the directory is already inside a repository
        #[arg(long)]
        git: bool,
    },

    /// Compile the package and record a new build
    #[command(long_about = "\
Compile and validate every schema, then freeze the result into the package's \
content-addressable store (`.comline/`). A build is recorded under a \
pre-release version: the release it leads to and a count (`0.3.0-dev.2`). \
The release follows the largest change since the last release; \
`comline package release` makes it.

Examples:
  comline package build
  comline package build --watch")]
    Build {
        /// Rebuild automatically when a schema or `config.idp` changes
        #[arg(short, long, conflicts_with = "reconcile")]
        watch: bool,

        /// Before building, put this commit back beside the current head, so
        /// the build reconciles the two: for a Git merge whose conflict on
        /// `.comline/refs/heads/main` was resolved by picking one side, with
        /// the dropped side's head (a full hash)
        #[arg(long, value_name = "HASH")]
        reconcile: Option<String>,
    },

    /// Validate the package without freezing a version or writing artifacts
    #[command(long_about = "\
Parse, resolve and validate every schema and the package config, reporting the \
first error found. Unlike `build`, this never writes to `.comline/` and never \
bumps the version, so it is safe to run in editors and pre-commit hooks.")]
    Check,

    /// Release the builds since the last release as a version
    #[command(long_about = "\
Builds record history under pre-release versions (`0.3.0-dev.2`: the release \
they lead to, and a count). A release is the version consumers see. This builds \
first, so what's released is what's in `src/` now, then creates the version from \
the highest bump the changes since the last release call for: a breaking change \
is a major (before 1.0, the minor), a new feature a minor, anything else a patch. \
The first release is 0.1.0.

`--raise` releases a higher bump than the changes show (a behaviour change the \
schema can't express), with a `--reason` recorded with the release. It never \
lowers the bump.

`comline package release 1.0` makes a 0.x package stable: it says what 1.0 commits to \
and what the package exposes, then releases 1.0.0.

Raising to major and releasing 1.0 ask for confirmation on a terminal; \
otherwise pass `--yes`.

Examples:
  comline package release
  comline package release --raise minor --reason \"`ping` now retries on timeout\"
  comline package release 1.0")]
    Release {
        /// `1.0`, to make a 0.x package stable; otherwise omitted
        version: Option<String>,

        /// Release a higher bump than the changes call for
        #[arg(long, value_enum, value_name = "LEVEL")]
        raise: Option<ReleaseLevel>,

        /// Why: required with `--raise`, recorded with the release
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,

        /// Don't ask for confirmation
        #[arg(long, short)]
        yes: bool,
    },
}

/// `comline config <subcommand>`.
#[derive(Debug, clap::Subcommand)]
pub enum ConfigCommand {
    /// Write a `comline.toml`: a package's own, or a consumer's naming its package
    #[command(long_about = "\
In a package: write the `comline.toml` `comline package new` writes, every \
setting commented out, so code lands in \
`generated/{{language}}/{{namespace}}.{{ext}}`.

Anywhere else: write a consumer's `comline.toml`, naming the package it \
generates (`package = \"../api\"`), so `comline generation` here writes \
that package's code into this directory. The package is `--package`'s \
directory, or the commit `--git` and `--commit` name of a repository holding \
it at its root, or on a terminal is asked for (registries are listed, and \
not available yet). With a terminal, `--git` without `--commit` asks for the \
commit. The package is checked first: nothing is written for a directory with \
no `config.idp`, or a commit that can't be fetched or has none at its root. \
A commit is fetched into the shared cache (`comline cache dir`). A path is \
given from where the command runs and written from the file's directory.

Refused when a `comline.toml` already exists, and for `--package` in a \
package's own directory.

Examples:
  comline config init
  comline config init --package ../api
  comline config init --path client --package api
  comline config init --git https://github.com/acme/api --commit 4f2c9e1d…")]
    Init {
        /// The package the consumer's `comline.toml` generates: its directory
        #[arg(long, value_name = "DIR")]
        package: Option<PathBuf>,

        /// The package the consumer's `comline.toml` generates: a git repository holding it at its root (with `--commit`)
        #[arg(long, value_name = "URI", conflicts_with = "package")]
        git: Option<String>,

        /// The commit of `--git`'s repository, by its SHA
        #[arg(long, value_name = "SHA", requires = "git")]
        commit: Option<String>,
    },

    /// Show which `comline.toml` a run here reads and what it resolves to
    #[command(long_about = "\
Show the `comline.toml` a run here reads (the nearest one from the current \
directory up, or `--config`'s), the package it generates, each target as it \
resolves (language, output, mode, layout, versions) and the `[doc]` output \
and formats. Reads only.

Examples:
  comline config show
  comline config show --config ci/comline.server.toml")]
    Show,

    /// Check that the `comline.toml` a run here reads resolves
    #[command(long_about = "\
Check the `comline.toml` a run here reads: it parses (unknown keys are \
errors), the package it names exists and compiles, every target resolves \
against the languages that package declares, and `[doc]` resolves. \
`comline package check` checks the package itself. Writes nothing.

Examples:
  comline config check
  comline config check --config ci/comline.server.toml")]
    Check,
}

/// `comline doc <subcommand>`.
#[derive(Debug, clap::Subcommand)]
pub enum DocCommand {
    /// Open the generated documentation with the system's default handler
    #[command(long_about = "\
Open the generated documentation: `<out>/<format>/index.html` (HTML), \
`index.md` (Markdown) or `index.json` (JSON). `--out` is read as in \
`comline doc`.

With no FORMAT, `html` is opened when it is among `[doc] formats` or is \
already rendered (`comline doc --format html` leaves no trace in the \
config), else the first configured format.

If that file doesn't exist, the format is rendered first (as \
`comline doc --format FORMAT` would). If it does, it is opened as it is, \
without re-rendering; run `comline doc` to refresh it. HTML opens in the \
browser named by `$BROWSER`, else the system's default. With no display, or \
when nothing opens, the absolute path is printed and the exit status is 0.

Examples:
  comline doc open
  comline doc open markdown
  comline doc open html --out site")]
    Open {
        /// `html`, `markdown` or `json`; default `html` if configured or already rendered, else the first configured format
        #[arg(value_name = "FORMAT")]
        format: Option<String>,
    },
}

/// `comline deps <subcommand>`.
#[derive(Debug, clap::Subcommand)]
pub enum DepsCommand {
    /// Add a dependency to `config.idp`, resolved and pinned
    #[command(long_about = "\
Declare another Comline package as a dependency. It is resolved first, the way \
`package check` resolves it (a git pin is fetched into the shared cache, \
`comline cache dir`, then compiled), so an entry that wouldn't resolve is never written. Its entry then \
goes into `config.idp`'s `dependencies` block, with `hash` pinned to the content \
just compiled: if the dependency changes later, the build fails until the pin is \
updated. The rest of `config.idp` is left as written.

It is named by its own `config.idp` (`congregation shared_types`), and its \
schemas are imported under that name: `use shared_types::models::Thing`. A git \
dependency is fetched before its name is known.

A git dependency is somebody else's: once it's fetched, its repository, its commit and \
the git dependencies it brings along are shown, and on a terminal you are asked whether \
to add it; otherwise pass `--yes`. After that its pin protects it.

If it has `@unverified` protocols, what each gives up is shown and, on a \
terminal, you are asked to accept it (see `comline deps accept`); otherwise pass \
`--accept-unverified`. Nothing is written unless it's accepted.

Examples:
  comline deps add ../shared-types
  comline deps add --git https://github.com/acme/net --commit 4f2c9e1 --version 1.2.0
  comline deps add --git https://github.com/acme/net --commit 4f2c9e1 --version 1.2.0 --yes")]
    Add {
        /// A package on disk, relative to this package's directory
        #[arg(
            value_name = "DIR",
            required_unless_present = "git",
            conflicts_with = "git"
        )]
        dir: Option<PathBuf>,

        /// Fetch it from this git repository instead
        #[arg(long, value_name = "URI", requires_all = ["commit", "version"])]
        git: Option<String>,

        /// Commit to pin (with `--git`)
        #[arg(long, value_name = "SHA", requires = "git")]
        commit: Option<String>,

        /// Version that commit stands for (with `--git`)
        #[arg(long, value_name = "VERSION", requires = "git")]
        version: Option<String>,

        /// Don't pin its content hash (say, a path dependency still being worked on)
        #[arg(long)]
        no_hash: bool,

        /// Add it from its git repository without being asked (with `--git`)
        #[arg(long, requires = "git")]
        yes: bool,

        /// Accept what its `@unverified` protocols give up without being asked
        #[arg(long)]
        accept_unverified: bool,
    },

    /// Accept what a dependency's `@unverified` protocols give up
    #[command(long_about = "\
A protocol marked `@unverified` gives up guarantees Comline otherwise gives its \
peers (a `none` handshake gives up schema and wire agreement), and a \
package depending on it has to accept that in its own `config.idp`. What is \
written is pinned to the chain to each cause: this shows what each protocol \
gives up, why and through which chains, then writes `accept_unverified` into \
the dependency's entry, a block like \
`Billing = { bounded_size = [[billing::api::Order.blob]] }`. The rest of \
`config.idp` is left as written, other protocols' entries included.

Run it again when a dependency's update gives up through a new cause, even of \
a guarantee already accepted: the build stops until the new chain is accepted, \
and it is shown first, marked new. A protocol accepted in the older form, a \
list of guarantees, is rewritten as pins when it is named here.

Requires confirmation: on a terminal you are asked; otherwise pass `--yes`.

Examples:
  comline deps accept billing            every unverified protocol in `billing`
  comline deps accept billing::Billing   just `Billing`")]
    Accept {
        /// The dependency, or one protocol in it: `NAME` or `NAME::PROTOCOL`
        target: String,

        /// Accept without being asked
        #[arg(long, short)]
        yes: bool,
    },

    /// Re-pin a dependency's `hash` to the content it has now
    #[command(long_about = "\
Resolve the dependency the way `add` does (a git pin is fetched into the \
shared cache, then compiled) and write its `hash` as the content just \
compiled. Use it when a dependency's content changed on purpose: the build \
fails on the old pin until it's updated. A dependency that doesn't resolve is \
never pinned, and an entry written without a hash (`add --no-hash`) gains one. \
The old and new hash are printed; if they're the same, nothing is written.

`--commit` and `--version` (both, git dependencies only) move the dependency \
to another commit in the same step.

If the new content gives up more through `@unverified` than the entry already \
accepts, what it gives up is shown and, on a terminal, you are asked to accept \
it (see `comline deps accept`); otherwise pass `--accept-unverified`. Nothing \
is written unless it's accepted.

Examples:
  comline deps pin shared_types
  comline deps pin net --commit 9b1d3e7 --version 1.3.0")]
    Pin {
        /// The dependency to pin
        name: String,

        /// Move a git dependency to this commit (with `--version`)
        #[arg(long, value_name = "SHA", requires = "version")]
        commit: Option<String>,

        /// Version that commit stands for (with `--commit`)
        #[arg(long, value_name = "VERSION", requires = "commit")]
        version: Option<String>,

        /// Accept what its `@unverified` protocols give up without being asked
        #[arg(long)]
        accept_unverified: bool,
    },

    /// List the declared dependencies
    #[command(long_about = "\
One line per dependency in `config.idp`: its name, where it comes from (a path, \
or a git URI at a commit and its version), what its hash is pinned to \
(`unpinned` if it isn't) and what `accept_unverified` accepts of it.

It only reads `config.idp`: nothing is resolved or fetched, and nothing is \
written, `.comline/` included. `--json` prints the same as JSON, with every \
commit and hash in full.

Examples:
  comline deps list
  comline deps list --json")]
    List {
        /// Print the dependencies as JSON
        #[arg(long)]
        json: bool,
    },

    /// Remove a dependency from `config.idp`
    #[command(long_about = "\
Take NAME's entry out of `config.idp`'s `dependencies` block. The rest of \
`config.idp` is left as written.

A dependency a schema still imports (`use NAME::...`) isn't removed: the error \
lists each use, by file and line, and nothing is written. Remove or change \
those first.

Examples:
  comline deps remove shared_types
  comline deps remove shared_types --dry-run")]
    Remove {
        /// The dependency to remove
        name: String,

        /// Show what would be removed without writing anything
        #[arg(long)]
        dry_run: bool,
    },
}

/// `comline trace <subcommand>`.
#[derive(Debug, clap::Subcommand)]
pub enum TraceCommand {
    /// Run a command and show its calls from the first one on
    #[command(long_about = "\
Run a command with `COMLINE_TRACE` set, and show what `comline trace watch` shows, \
from the first call on. Processes that the command starts are followed too, so \
`cargo run` or a script does. 64-bit Linux only, for now.

A Rust program records by itself in a debug build, and in a release build on each \
connection that's given the observer `FromEnv`: see `comline trace --help`. When \
several programs record at the same time, the first is shown, and the others are \
named.

The calls are drawn on stderr, below what the command prints. For that, its output \
goes through a pipe, so many programs drop their colors. With `--plain`, or when \
stderr isn't a terminal, the command keeps this one's output, and each call is a \
line on stderr. Nothing of it goes to stdout.

It ends when the command does, with the same exit code. Ctrl-C reaches the command. \
If the command fails, what a killed process recorded is kept, and how to show it is \
printed.

Examples:
  comline trace run -- cargo run
  comline trace run -- ./server --port 8080
  comline --plain trace run -- ./client 2> calls.log
  COMLINE_TRACE_NAME=shop comline trace run -- ./server")]
    Run {
        /// Record below this directory, not the usual one
        #[arg(long, value_name = "DIR")]
        directory: Option<PathBuf>,

        /// The command, with its arguments
        #[arg(value_name = "COMMAND", required = true, trailing_var_arg = true)]
        command: Vec<std::ffi::OsString>,
    },

    /// Show a process's calls as they happen, how often and how long they take
    #[command(long_about = "\
Show a process's calls as they happen, with their rates, latencies and failures. \
64-bit Linux only, for now.

Without a process id, it follows the one process that records, or waits for one \
to start. When that ends, it waits for the same program to start again, until \
Ctrl-C. With an id, it stops when the process ends. The id of one that was \
killed shows the last of what it recorded.

Calls have the names of the schemas the process was built with, when they're in \
the package here (or `--path`'s): its working tree or a version in its history. \
Otherwise they're shown by their numbers.

Off a terminal, or with `--plain`, it prints a line for each call from now on, \
and the totals at the end.

Examples:
  comline trace watch
  comline trace watch 4242
  comline --path ../api trace watch
  comline --plain trace watch 4242 > calls.log")]
    Watch {
        /// The process to follow, by its id
        #[arg(value_name = "PROCESS")]
        process: Option<u32>,

        /// Look for processes that record in this directory, not in the usual one
        #[arg(long, value_name = "DIR")]
        directory: Option<PathBuf>,
    },

    /// Offer what every recording process does to Prometheus, at `/metrics`
    #[command(long_about = "\
Follow every process of this user that records, those that start later included, \
and offer what they do at `/metrics` for Prometheus to collect: calls by outcome, \
how long they took, connections, frames and failures. 64-bit Linux only, for now.

Metrics are labelled with the program, the protocol, the call and the outcome. \
What calls carry is never shown. It listens on this machine only, unless \
`--listen` says otherwise.

Calls have the names of the schemas a process was built with, when they're in \
one of the packages given, or without any in the package here. Otherwise the \
labels are their numbers.

Examples:
  comline trace serve
  comline trace serve --package ../orders --package ../billing
  comline trace serve --listen 0.0.0.0:10070
  comline trace serve --directory /run/shop
  comline trace dashboard > comline.json")]
    Serve {
        /// Where to listen; port 0 picks a free one
        #[arg(long, value_name = "ADDRESS", default_value = "127.0.0.1:10070")]
        listen: std::net::SocketAddr,

        /// Take names from the package in this directory (repeatable)
        #[arg(long = "package", value_name = "DIR")]
        packages: Vec<PathBuf>,

        /// Look for processes that record in this directory, not in the usual one
        #[arg(long, value_name = "DIR")]
        directory: Option<PathBuf>,
    },

    /// Print a Grafana dashboard for what `trace serve` offers
    #[command(long_about = "\
Print a Grafana dashboard, as JSON, for the metrics of `comline trace serve`. In \
Grafana, import it under Dashboards, and pick the Prometheus that collects them.

Examples:
  comline trace dashboard > comline.json")]
    Dashboard,
}

/// `comline cache <subcommand>`.
#[derive(Debug, clap::Subcommand)]
pub enum CacheCommand {
    /// Print where the cache is
    Dir,

    /// Remove every repository and checkout in the cache
    #[command(long_about = "\
Remove the repositories and checkouts in the cache (its `git/` directory). \
They can all be fetched again, and are when a dependency is next resolved, \
so this asks nothing. The directory `COMLINE_CACHE` names is left in place.")]
    Clean,
}

/// `comline component <subcommand>`.
#[derive(Debug, clap::Subcommand)]
pub enum ComponentCommand {
    /// Install a component: download it by name, or take it from a file
    #[command(long_about = "\
Install a component. By name, like `comline/rust`, the newest release this comline \
can use is downloaded and checked against its hash. Comline's own come from its \
repositories. For anyone else's, `--from` says which repository. Those are unsafe, as \
is any file: you're asked before one is first used (see `comline component trust`).

From a file, it's a release's archive or a `.wasm`.

Either way it is run once, with no access to files, the environment or the network, \
to ask what it is and which version. Only a `.wasm` can be a component.

Adding one again changes nothing, or repairs it if its copy was damaged. Another \
file with the same name and version is refused until the installed one is removed.

Examples:
  comline component add comline/rust
  comline component add comline/rust --version 0.1.0 --symbols
  comline component add acme/go --from https://github.com/acme/comline-go
  comline component add comline-gen-rust.tar.gz --symbols comline-gen-rust-symbols.tar.gz")]
    Add {
        /// Its name, like `comline/rust`, or a file: a release's archive or a `.wasm`
        #[arg(value_name = "NAME|FILE")]
        component: String,

        /// Exactly this version, not the newest
        #[arg(long, value_name = "VERSION")]
        version: Option<String>,

        /// The repository that releases it, when it isn't one of Comline's own
        #[arg(long, value_name = "URL")]
        from: Option<String>,

        /// Install it only if this is its hash (`blake3:…`)
        #[arg(long, value_name = "HASH")]
        hash: Option<String>,

        /// What to call it, for a `.wasm`: `<owner>/<name>`. An archive says its own name
        #[arg(long, value_name = "OWNER/NAME")]
        name: Option<String>,

        /// Its debug symbols too: downloaded with it, or for a file, the file they're in
        #[arg(long, value_name = "FILE", num_args = 0..=1)]
        symbols: Option<Option<PathBuf>>,
    },

    /// Install the newest release of what's installed
    #[command(long_about = "\
Look for a newer release of every installed component, or of one, and install it. \
Each is looked for where it was downloaded from; one installed from a file is \
skipped, and so is a linked build. Its debug symbols are updated too, if they're \
installed. A new version of anyone's but Comline's own is unsafe until you trust it.

The older version stays installed, since a `comline.toml` can name an exact one. \
`comline component remove` removes it.

Examples:
  comline component update
  comline component update comline/rust")]
    Update {
        /// Only this one, like `comline/rust`
        #[arg(value_name = "OWNER/NAME")]
        name: Option<String>,

        /// Install it only if this is its hash (`blake3:…`)
        #[arg(long, value_name = "HASH", requires = "name")]
        hash: Option<String>,
    },

    /// List the installed components
    List {
        /// Print the list as JSON, with all that each component says it supports
        #[arg(long)]
        json: bool,
    },

    /// Trust an installed component that isn't Comline's own, as exactly this version
    #[command(long_about = "\
Trust one version of a component that isn't Comline's own, on this machine. Until then \
it's unsafe, and nothing uses it: it runs in a sandbox, but the code it writes runs in \
your programs. The first command that needs it asks as well.

You're shown what is known about it, and type its name to confirm. `--hash` names the \
exact file in place of that, for scripts. A new version has to be trusted again.

Your answers are in `COMLINE_TRUST` when it's set, else in `comline/trust.json` in the \
platform's configuration directory (`~/.config` on Linux, `~/Library/Application \
Support` on macOS, `%APPDATA%` on Windows).

Examples:
  comline component trust acme/go
  comline component trust acme/go --version 1.2.0 --hash blake3:9f2c...")]
    Trust {
        /// Its name, like `acme/go`
        #[arg(value_name = "OWNER/NAME")]
        name: String,

        /// Which version, when it isn't the newest installed
        #[arg(long, value_name = "VERSION")]
        version: Option<String>,

        /// Trust it only if this is its hash (`blake3:…`). Nothing is asked then
        #[arg(long, value_name = "HASH")]
        hash: Option<String>,
    },

    /// Take back your trust in a component, or in a program a project names by its path
    Untrust {
        /// A component's name, for all its versions, or the program's path
        #[arg(value_name = "NAME|PATH")]
        what: String,
    },

    /// Use your own build of a component from where you build it
    #[command(long_about = "\
Link a component to the `.wasm` you build. It's used from there, as you last built it, \
in place of any installed version, and nothing asks whether you trust it. For writing a \
generator, or working on someone else's.

A build needs a name of its own: `comline/...` is for Comline's.

Examples:
  comline component link target/wasm32-wasip1/release/comline-gen-go.wasm --name me/go
  comline component unlink me/go")]
    Link {
        /// The `.wasm` you build
        #[arg(value_name = "FILE")]
        file: PathBuf,

        /// What to call it
        #[arg(long, value_name = "OWNER/NAME")]
        name: String,
    },

    /// Stop using your own build of a component
    Unlink {
        /// Its name, like `me/go`
        #[arg(value_name = "OWNER/NAME")]
        name: String,
    },

    /// Remove an installed component, and its debug symbols
    Remove {
        /// Its name, like `comline/rust`
        #[arg(value_name = "OWNER/NAME")]
        name: String,

        /// Which version, when several are installed
        #[arg(long, value_name = "VERSION")]
        version: Option<String>,
    },
}

/// `comline store <subcommand>`.
#[derive(Debug, clap::Subcommand)]
pub enum StoreCommand {
    /// Show the store's format, its versions, and whether it needs migrating
    #[command(long_about = "\
Show the IR format `.comline/` is stamped with and the one this comline writes, \
whether the store can be used as it is or needs `comline store migrate` (or \
`reset`), the versions in it with the unknowns each records, and the backups \
left beside it. Reads only.")]
    Status,

    /// Migrate the store to the format this comline writes
    #[command(long_about = "\
Migrate `.comline/` from the format it is stamped with to the one this comline \
writes, a step at a time. The migrated store is written beside the old one, \
verified, and swapped in; the old one is kept as `.comline.format-N.bak/` until \
`comline store prune`. An \
interrupted migration is finished by running this again. On a migrated store it \
does nothing.

`--check` plans the migration and stops: it writes nothing (no lock, no \
directory) and prints what would happen. Its exit code is 0 for nothing to do, \
2 for would migrate, 3 for would be refused, so it works as a CI guard (\"the \
checked-in store is current\") and before an upgrade.

Examples:
  comline store migrate --check
  comline store migrate
  comline store migrate --assume-format 3
  comline store migrate --map hashes.txt")]
    Migrate {
        /// Plan the migration and print it; write nothing. Exits 0 (nothing to do), 2 (would migrate), 3 (would be refused)
        #[arg(long, conflicts_with_all = ["map", "restart"])]
        check: bool,

        /// The format of a store that has lost its `FORMAT_VERSION` stamp; every object must decode under it
        #[arg(long, value_name = "N")]
        assume_format: Option<u32>,

        /// Write the old and new hash of every commit to FILE, one `<old> <new>` line each, oldest first
        #[arg(long, value_name = "FILE")]
        map: Option<PathBuf>,

        /// Remove a partial `.comline.migrating/` (one that failed verification, or that the store has moved on from) and migrate again
        #[arg(long)]
        restart: bool,
    },

    /// Check the store: every object, reference and version
    #[command(long_about = "\
Run the checks on the store as it is: every object decompresses and matches its \
hash, every reference resolves, and every version decodes. A damaged store says \
which file, and what to do. Reads only. The exit code is 1 when the store fails.")]
    Verify,

    /// Remove the backups a migration or a reset left, and the old git checkouts
    #[command(long_about = "\
Remove the `.comline.format-N.bak/` backups beside `.comline/`. A backup is \
removed only when the store that replaced it passes `comline store verify`; \
until you run this nothing removes one, however long it has been there. \
This cannot be undone. Also removes `.comline/deps-cache/`, where git \
dependencies were checked out before they moved to the shared cache.

On a terminal you are shown which backups would go and asked to confirm; \
without one, pass `--force`. With no backups it says so and asks nothing.")]
    Prune {
        /// Don't ask: the command is the confirmation (needed without a terminal)
        #[arg(long)]
        force: bool,
    },

    /// Move the store aside and start a new version history
    #[command(long_about = "\
Move `.comline/` to `.comline.format-N.bak/` and start a new store at the next \
build. This is the way on for a store with no path to the current format (an \
older one nothing migrates, one with no stamp). Nothing is deleted: the backup \
keeps every version until `comline store prune`. A \
store written by a newer comline is never reset.

To delete the history for good, run `comline store prune` after this. \
Generated code is left alone; `comline generation clean` removes it.

On a terminal you are shown exactly what it will do and asked to confirm it; \
without one, pass `--force`. No other command resets a store or offers to.")]
    Reset {
        /// Don't ask: the command is the confirmation (needed without a terminal)
        #[arg(long)]
        force: bool,
    },

    /// Show the schema changes between two built versions
    #[command(long_about = "\
Compare two frozen versions from the package's `.comline/` store and print the \
breaking changes, new features and modifications between them — the same \
report `comline package build` shows, on demand.

Each argument is a version string (`0.2.0`), a commit hash, or `HEAD`.

Examples:
  comline store diff 0.1.0 0.2.0
  comline store diff 0.1.0      # compares 0.1.0 against HEAD")]
    Diff {
        /// Base version: a version string, a commit hash, or `HEAD`
        #[arg(value_name = "OLD")]
        old: String,

        /// Target version: a version string, a commit hash, or `HEAD`
        #[arg(value_name = "NEW", default_value = "HEAD")]
        new: String,
    },
}

/// `comline generation <subcommand>`.
#[derive(Debug, clap::Subcommand)]
pub enum GenerationCommand {
    /// Remove generated code
    #[command(long_about = "\
Remove the files `comline generation` writes: the whole output root (e.g. \
`generated/`), with anything else that's in it. `--target` limits it to one \
language's output, and to its own files in a root it shares. Does not touch \
`.comline/`; `comline store reset` starts a new version history.

Examples:
  comline generation clean
  comline generation clean --dry-run
  comline generation clean --target rust")]
    Clean {
        /// List what would be removed without deleting anything
        #[arg(long)]
        dry_run: bool,

        /// Only remove this language's output (e.g. `rust`); default: every configured target
        #[arg(short, long, value_name = "LANG")]
        target: Option<String>,
    },

    /// Name the generators this package was proven with in `config.idp`
    #[command(long_about = "\
Run the installed generator for each language `config.idp` declares, over the \
whole package and without writing what it generates, and then name that exact \
generator in the language's entry: its name, version and hash. Nothing changes \
unless every language works.

The entry says what this package was proven with. Whoever generates it can use \
another one. It's part of the package, so changing it calls for a patch release.

Examples:
  comline generation pin
  comline generation pin --target rust
  comline generation pin --generator acme/go@1.2.0
  comline generation pin --dry-run")]
    Pin {
        /// Only this language (e.g. `rust`); default: every declared one
        #[arg(short, long, value_name = "LANG")]
        target: Option<String>,

        /// The installed generator to use, for the languages it generates; default: the one `comline generation` would
        #[arg(long, value_name = "NAME[@VERSION]")]
        generator: Option<String>,

        /// Run the generators and say what would change, without changing `config.idp`
        #[arg(long)]
        dry_run: bool,

        /// Use this component though it isn't trusted, in this command only. Repeatable
        #[arg(long, value_name = "NAME")]
        allow_unsafe: Vec<String>,
    },
}

/// `--dependency-config`'s `<dependency>=<file.toml>`.
fn parse_dependency_config(value: &str) -> Result<(String, String), String> {
    match value.split_once('=') {
        Some((dependency, file)) if !dependency.is_empty() && !file.is_empty() => {
            Ok((dependency.to_string(), file.to_string()))
        }
        _ => Err(format!(
            "`{value}` isn't `<dependency>=<file.toml>`, e.g. \
             `--dependency-config shared=../shared-async.toml`"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dependency_config_is_a_dependency_and_a_file() {
        assert_eq!(
            parse_dependency_config("shared=../a.toml"),
            Ok(("shared".to_string(), "../a.toml".to_string()))
        );
        for bad in ["shared", "=a.toml", "shared=", ""] {
            assert!(parse_dependency_config(bad).is_err(), "{bad}");
        }
    }

    /// A command missing from [`COMMAND_GROUPS`] would be left out of
    /// `comline --help`.
    #[test]
    fn every_command_is_in_one_group() {
        let mut built = command();
        built.build();
        for sub in built.get_subcommands() {
            let groups = COMMAND_GROUPS
                .iter()
                .filter(|(_, names)| names.contains(&sub.get_name()))
                .count();
            assert_eq!(groups, 1, "`{}` is in {groups} groups", sub.get_name());
        }
    }
}
