//! The installed components (`comline component`), as the other commands use
//! them: the ones `comline.toml` names, and the default for what it doesn't.
//!
//! Which one is the default is `comline_components`' choice, the same for every
//! tool that reads the store.

use std::sync::Once;
use std::time::Duration;

use comline_codegen::program::{self, Program};
use comline_codegen::Registry;
use comline_components::{default_root, Digest, Error, Installed, Name, Store, COMPONENTS_ENV};
use comline_core::package::config::ir::frozen::ProvenGenerator;
use miette::{miette, Result};
use semver::Version;

use crate::external::{External, DEFAULT_TIMEOUT};
use crate::offer;
use crate::trust::{self, Standing, Use};
use crate::ui;

/// The store, for the commands that manage it.
pub fn store() -> Result<Store> {
    default_root().map(Store::at).ok_or_else(|| {
        miette!(
            help = format!("set {COMPONENTS_ENV} to the directory to use"),
            "there's nowhere to keep components: no home directory is known"
        )
    })
}

/// The store, for a command that uses what's installed, if this build can run
/// it. An entry that can't be read is a warning, once: whatever it was, it
/// isn't used.
fn usable() -> Option<Store> {
    static WARNED: Once = Once::new();
    let store = default_root()
        .filter(|_| cfg!(feature = "gen-wasm"))
        .map(Store::at)?;
    WARNED.call_once(|| warn(&store.list().problems));
    refresh_links(&store);
    Some(store)
}

/// Asks each linked build that has changed what it is now. One that can't say
/// keeps its last description, and whoever runs it says why it doesn't.
fn refresh_links(store: &Store) {
    for linked in store.list().components {
        let (Some(file), manifest) = (&linked.linked, &linked.manifest) else {
            continue;
        };
        let Ok(wasm) = linked.wasm() else { continue };
        let known = Digest::of(&wasm) == manifest.hash;
        if known || !trust::standing(&linked).is_ok_and(|s| s == Standing::Linked) {
            continue;
        }
        let described = External::wasm(manifest.name.as_str(), &wasm, DEFAULT_TIMEOUT)
            .and_then(|build| build.describe());
        if let Ok(description) = described {
            let _ = store.link(manifest.name.clone(), file, &wasm, description);
        }
    }
}

fn warn(problems: &[Error]) {
    for problem in problems {
        ui::warn(problem.to_string());
    }
}

/// The installed component `named`, offered when it's missing and is one of
/// Comline's own.
pub fn installed(named: &program::Installed) -> Result<Installed> {
    let missing = format!("`{}` isn't installed", Program::Installed(named.clone()));
    installed_for(named, missing)
}

/// The generator that a graph's packages were proven with, offered when it's
/// missing. Never another version in its place: which one is installed would
/// then decide what a package generates. A linked build of it is the one, as
/// everywhere, and a file that isn't the one they name is used and told
/// ([`Event::ProvenWithAnother`](comline_codegen_pipeline::generate::Event)).
pub fn proven(language: &str, proven: &ProvenGenerator) -> Result<Program> {
    let named = program::Installed {
        name: proven.name.clone(),
        version: Some(proven.version.clone()),
    };
    let missing = format!(
        "this package was proven with the {language} generator {} {}, which isn't installed \
         (`generator` in comline.toml can name another)",
        proven.name, proven.version
    );
    installed_for(&named, missing).map(|found| program(&found))
}

/// [`installed`], saying `missing` when it isn't.
fn installed_for(named: &program::Installed, missing: String) -> Result<Installed> {
    let name: Name = named.name.parse().map_err(|e: String| miette!("{e}"))?;
    let version = named.version.as_deref().map(|v| {
        Version::parse(v).map_err(|e| miette!("`{name}`: `{v}` isn't a component's version: {e}"))
    });
    let version = version.transpose()?;
    let store = store()?;
    refresh_links(&store);
    let mut found = store.find(&name, version.as_ref());
    if found.is_none() && offer::component(&name, version.as_ref(), missing.clone())? {
        found = store.find(&name, version.as_ref());
    }
    found.ok_or_else(|| {
        miette!(
            help = format!(
                "install it with `comline component add {name} --from <repository>`, or from a \
                 file; `comline component list` shows what's installed"
            ),
            "{missing}"
        )
    })
}

/// The installed component whose file has `hash`, `blake3:...`. Not a linked
/// build: its file changes.
pub fn with_hash(hash: &str) -> Result<Option<Installed>> {
    let found = store()?.list().components;
    let is_it = |c: &Installed| c.linked.is_none() && c.manifest.hash.to_string() == hash;
    Ok(found.into_iter().find(is_it))
}

/// Opens the installed component `named`.
pub fn open(named: &program::Installed, timeout: Duration, usage: &Use) -> Result<External> {
    let found = installed(named)?;
    let name = &found.manifest.name;
    usage.component(&found)?;
    let wasm = found.wasm().map_err(|e| {
        let help = match &found.linked {
            Some(_) => format!("build it again, or `comline component unlink {name}`"),
            None => "add it again to repair it: `comline component add`".to_string(),
        };
        miette!(help = help, "{e}")
    })?;
    if let Some(file) = &found.linked {
        ui::note(format!("{name}: your local build, {}", file.display()));
    }
    External::wasm(name.as_str(), &wasm, timeout)
}

/// What's installed for `language`, for a target that names no generator.
pub fn default_generator(language: &str) -> Result<Option<Program>> {
    Ok(default_installed(language)?.as_ref().map(program))
}

/// [`default_generator`], as it's installed.
pub fn default_installed(language: &str) -> Result<Option<Installed>> {
    default("generator", None, |store, _| {
        store.default_generator(language, None)
    })
}

/// What names `component`, at its version.
pub fn program(component: &Installed) -> Program {
    Program::Installed(program::Installed {
        name: component.manifest.name.to_string(),
        version: Some(component.manifest.version.to_string()),
    })
}

/// What's installed for `format` in place of the built-in renderer.
pub fn default_renderer(format: &str, builtin: Option<&str>) -> Result<Option<Program>> {
    let found = default("renderer", builtin, |store, builtin| {
        store.default_renderer(format, builtin)
    })?;
    Ok(found.as_ref().map(program))
}

/// `key` is what names one in `comline.toml`.
fn default(
    key: &str,
    builtin: Option<&str>,
    choose: impl Fn(&Store, Option<&Version>) -> comline_components::Result<Option<Installed>>,
) -> Result<Option<Installed>> {
    let Some(store) = usable() else {
        return Ok(None);
    };
    let builtin = builtin
        .map(Version::parse)
        .transpose()
        .map_err(|e| miette!("a built-in renderer has no proper version: {e}"))?;
    choose(&store, builtin.as_ref()).map_err(|e| {
        miette!(
            help = format!(
                "name the one to use in comline.toml, like `{key} = {{ name = \"acme/{key}\" }}`"
            ),
            "{e}"
        )
    })
}

/// Every generator a target can get without naming one, for what each supports.
/// They don't generate from here.
pub fn generators() -> Registry {
    let Some(store) = usable() else {
        return Registry::new();
    };
    let (registry, problems) = store.generators(&Registry::new());
    // The others were warned about already.
    let ambiguous = |e: &Error| matches!(e, Error::Ambiguous { .. });
    warn(&problems.into_iter().filter(ambiguous).collect::<Vec<_>>());
    registry
}
