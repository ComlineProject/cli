mod bounds_migration;
mod changes;
mod cli;
mod commands;
mod components;
mod error;
mod external;
mod history;
mod offer;
mod release;
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod trace;
mod trust;
mod ui;
mod watch;

use std::env;
use std::process::ExitCode;

use clap::FromArgMatches;
use miette::Result;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use cli::{
    CacheCommand, Cli, Commands, ComponentCommand, ConfigCommand, DepsCommand, GenerationCommand,
    PackageCommand, StoreCommand, TraceCommand,
};

fn main() -> ExitCode {
    reset_sigpipe();

    let cli = parse_cli();

    init_tracing(&cli);
    ui::set_quiet(cli.quiet);
    ui::set_verbose(cli.verbose > 0);
    ui::set_plain(cli.plain);

    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(report) => {
            let code = error::exit_code_for(&report);
            // `store migrate --check` reports through its exit code; what it
            // found is already printed.
            if matches!(
                report.downcast_ref::<error::CliError>(),
                Some(error::CliError::Exit(_))
            ) {
                return ExitCode::from(code as u8);
            }
            ui::error(format!("{report}"));
            for cause in report.chain().skip(1) {
                ui::error(format!("  caused by: {cause}"));
            }
            // A diagnostic's own advice (`#[diagnostic(help(...))]`), last.
            if let Some(help) = report.help() {
                ui::help(help.to_string());
            }
            ExitCode::from(code as u8)
        }
    }
}

/// Parse CLI args with an enriched `--version` (`-V` stays the bare
/// `CARGO_PKG_VERSION` `clap`'s derive attribute already gives `Cli`). Its
/// `core-rev:` line is the `comline-core` commit the CLI links, 40 hex digits,
/// which an editor compares with the one its language server reports.
/// Built as a `Command`, not the `#[command(long_version = ...)]` derive
/// attribute, because `build.rs` also compiles `cli.rs` (via `#[path]`, for
/// man-page/completion generation) *before* it has emitted these env vars
/// for the real binary — a `const` baked in by that attribute would need
/// `env!()`, which hard-fails the build in that earlier context. Building
/// the string here instead, with `option_env!()`, means every field just
/// degrades to `"unknown"` if `build.rs`'s own `git`/`date` capture
/// (`emit_version_info`) came up empty, rather than failing anything.
fn parse_cli() -> Cli {
    let long_version = format!(
        "{}\ncommit-hash: {}\ncommit-branch: {}\ncommit-count: {}\nbuild-date: {}\ncore-rev: {}",
        env!("CARGO_PKG_VERSION"),
        option_env!("COMLINE_GIT_HASH").unwrap_or("unknown"),
        option_env!("COMLINE_GIT_BRANCH").unwrap_or("unknown"),
        option_env!("COMLINE_COMMIT_COUNT").unwrap_or("unknown"),
        option_env!("COMLINE_BUILD_DATE").unwrap_or("unknown"),
        option_env!("COMLINE_CORE_REV").unwrap_or("unknown"),
    );
    // `Command::long_version` needs a `&'static str`, not an owned
    // `String` - leaking it is fine here, it lives for the process anyway.
    let long_version: &'static str = Box::leak(long_version.into_boxed_str());
    let matches = cli::command().long_version(long_version).get_matches();
    Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit())
}

/// `tracing` carries `comline-core` diagnostics only; the CLI's own output goes
/// through [`ui`]. Everything is written to stderr so stdout stays a clean
/// channel for payloads (`comline completions`, `comline targets`). Verbosity
/// is shifted down a notch from the usual so the default run is quiet: `-v`
/// shows info, `-vv` debug, `-vvv` trace. `RUST_LOG` still overrides.
fn init_tracing(cli: &Cli) {
    let level = if cli.quiet {
        "error"
    } else {
        match cli.verbose {
            0 => "warn",
            1 => "info",
            2 => "debug",
            _ => "trace",
        }
    };

    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new(
            env::var("RUST_LOG")
                .unwrap_or_else(|_| format!("comline={level},comline_core={level}")),
        ))
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .init();
}

/// Rust ignores `SIGPIPE`, so writing to a closed pipe (`comline completions
/// fish | head`) surfaces as an `EPIPE` write error that downstream libraries
/// `.expect()` into a panic. Restore the default disposition so the process just
/// exits quietly instead, like every other Unix CLI.
#[cfg(unix)]
fn reset_sigpipe() {
    // SAFETY: called once at startup, before any other threads exist.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

#[cfg(not(unix))]
fn reset_sigpipe() {}

fn run(cli: Cli) -> Result<()> {
    let work_dir = match cli.path {
        Some(path) => path,
        None => env::current_dir()
            .map_err(|e| miette::miette!("failed to determine the current directory: {e}"))?,
    };

    let config = cli.config.as_deref();

    match cli.command {
        Commands::Package { command } => match command {
            PackageCommand::New { name, git } => commands::new::run(&work_dir, &name, git),
            PackageCommand::Init { name, git } => {
                commands::new::init(&work_dir, name.as_deref(), git)
            }
            PackageCommand::Build { watch, reconcile } => {
                commands::build::run(&work_dir, watch, reconcile.as_deref())
            }
            PackageCommand::Check => commands::check::run(&work_dir),
            PackageCommand::Release {
                version,
                raise,
                reason,
                yes,
            } => commands::release::run(&work_dir, version.as_deref(), raise, reason, yes),
        },
        Commands::Config { command } => match command {
            ConfigCommand::Init {
                package,
                git,
                commit,
            } => {
                let source = match (package, git) {
                    (Some(dir), _) => Some(commands::config::Source::Dir(dir)),
                    (None, Some(uri)) => Some(commands::config::Source::Git { uri, commit }),
                    (None, None) => None,
                };
                commands::config::init(&work_dir, source)
            }
            ConfigCommand::Show => commands::config::show(&work_dir, config),
            ConfigCommand::Check => commands::config::check(&work_dir, config),
        },
        Commands::Fix { edition, dry_run } => commands::fix::run(&work_dir, edition, dry_run),
        Commands::Fmt {
            paths,
            check,
            print_config,
            explain,
        } => commands::fmt::run(&work_dir, &paths, check, print_config, explain),
        Commands::Inspect { json } => commands::inspect::run(&work_dir, config, json),
        Commands::Doc {
            out,
            doc_version,
            changelog_from,
            format,
            open,
            allow_unsafe,
            command,
        } => match command {
            Some(cli::DocCommand::Open { format }) => {
                commands::doc::open(&work_dir, config, out, format)
            }
            None => commands::doc::run(
                &work_dir,
                config,
                commands::doc::Flags {
                    out,
                    version: doc_version,
                    changelog_from,
                    formats: format,
                    open,
                    allow_unsafe,
                },
            ),
        },
        Commands::Generation {
            command: Some(GenerationCommand::Clean { dry_run, target }),
            ..
        } => commands::clean::run(&work_dir, config, dry_run, target.as_deref()),
        Commands::Generation {
            command:
                Some(GenerationCommand::Pin {
                    target,
                    generator,
                    dry_run,
                    allow_unsafe,
                }),
            ..
        } => commands::generation_pin::run(
            &work_dir,
            &commands::generation_pin::Flags {
                target,
                generator,
                dry_run,
                allow_unsafe,
            },
        ),
        Commands::Generation {
            target,
            out,
            layout,
            mode,
            external_std,
            no_external_std,
            dependencies,
            generate_deps,
            dependency_configs,
            validate_on_decode,
            dry_run,
            list,
            watch,
            allow_unsafe,
            command: None,
        } => {
            let overrides = comline_codegen::config::Overrides {
                target: target.as_deref(),
                out: out.as_deref().map(|p| p.to_str().unwrap_or_default()),
                layout: layout.as_deref(),
                mode: mode.as_deref(),
                // Two presence-only flags rather than one `Option<bool>`:
                // clap rejects passing both (`conflicts_with`), so at most
                // one is ever set.
                external_std: external_std
                    .then_some(true)
                    .or(no_external_std.then_some(false)),
                validate_on_decode: validate_on_decode.as_deref(),
                dependencies: dependencies.as_deref(),
                generate_dependencies: generate_deps,
                dependency_configs: dependency_configs
                    .iter()
                    .map(|(dependency, file)| (dependency.as_str(), file.as_str()))
                    .collect(),
                ..Default::default()
            };
            let flags = commands::generation::Flags {
                dry_run,
                list,
                watch,
                allow_unsafe,
            };
            commands::generation::run(&work_dir, config, &overrides, &flags)
        }
        Commands::Cache { command } => match command {
            CacheCommand::Dir => commands::cache::dir(),
            CacheCommand::Clean => commands::cache::clean(),
        },
        Commands::Component { command } => match command {
            ComponentCommand::Add {
                component,
                version,
                from,
                hash,
                name,
                symbols,
            } => commands::component::add(commands::component::Add {
                component,
                version,
                from,
                hash,
                name,
                symbols,
            }),
            ComponentCommand::Update { name, hash } => {
                commands::component::update(name.as_deref(), hash.as_deref())
            }
            ComponentCommand::List { json } => commands::component::list(json),
            ComponentCommand::Trust {
                name,
                version,
                hash,
            } => commands::component::trust(&name, version.as_deref(), hash.as_deref()),
            ComponentCommand::Untrust { what } => trust::untrust_named(&what),
            ComponentCommand::Link { file, name } => commands::component::link(&file, &name),
            ComponentCommand::Unlink { name } => commands::component::unlink(&name),
            ComponentCommand::Remove { name, version } => {
                commands::component::remove(&name, version.as_deref())
            }
        },
        Commands::Store { command } => match command {
            StoreCommand::Status => commands::store::status(&work_dir),
            StoreCommand::Migrate {
                check,
                assume_format,
                map,
                restart,
            } => commands::store::migrate(
                &work_dir,
                commands::store::MigrateFlags {
                    check,
                    assume_format,
                    map,
                    restart,
                },
            ),
            StoreCommand::Verify => commands::store::verify(&work_dir),
            StoreCommand::Prune { force } => commands::store::prune(&work_dir, force),
            StoreCommand::Reset { force } => commands::store::reset(&work_dir, force),
            StoreCommand::Diff { old, new } => commands::diff::run(&work_dir, &old, &new),
        },
        Commands::Deps { command } => match command {
            DepsCommand::Add {
                dir,
                git,
                commit,
                version,
                no_hash,
                yes,
                accept_unverified,
            } => {
                let source = commands::add::Source::from_args(dir, git, commit, version)?;
                let options = commands::add::Options {
                    pin: !no_hash,
                    yes,
                    accept_unverified,
                };
                commands::add::run(&work_dir, source, options)
            }
            DepsCommand::Accept { target, yes } => commands::accept::run(&work_dir, &target, yes),
            DepsCommand::Pin {
                name,
                commit,
                version,
                accept_unverified,
            } => {
                // clap makes them come together.
                let to = commit
                    .zip(version)
                    .map(|(commit, version)| commands::pin::Move { commit, version });
                commands::pin::run(&work_dir, &name, to, accept_unverified)
            }
            DepsCommand::List { json } => commands::list::run(&work_dir, config, json),
            DepsCommand::Remove { name, dry_run } => {
                commands::remove::run(&work_dir, &name, dry_run)
            }
        },
        Commands::Conformance {
            implementation,
            wire,
            corpus,
            timeout,
            json,
        } => commands::conformance::run(
            &work_dir,
            &implementation,
            &wire,
            corpus.as_deref(),
            timeout,
            json,
        ),
        Commands::Trace { command } => match command {
            TraceCommand::Watch { process } => commands::trace::watch(&work_dir, config, process),
        },
        Commands::Completions { shell } => commands::completions::run(shell),
        Commands::Targets { features, json } => commands::targets::run(features, json),
    }
}
