//! The installed components (`comline component`), as the other commands use
//! them: the ones `comline.toml` names, and the default for what it doesn't.
//!
//! Which one is the default is `comline_components`' choice, the same for every
//! tool that reads the store.

use std::sync::Once;
use std::time::Duration;

use comline_codegen::program::{self, Program};
use comline_codegen::Registry;
use comline_components::{default_root, Error, Installed, Name, Store, COMPONENTS_ENV};
use miette::{miette, Result};
use semver::Version;

use crate::commands::generation::generator_registry;
use crate::external::External;
use crate::offer;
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
    Some(store)
}

fn warn(problems: &[Error]) {
    for problem in problems {
        ui::warn(problem.to_string());
    }
}

/// Opens the installed component `named`.
pub fn open(named: &program::Installed, timeout: Duration) -> Result<External> {
    let name: Name = named.name.parse().map_err(|e: String| miette!("{e}"))?;
    let version = named.version.as_deref().map(|v| {
        Version::parse(v).map_err(|e| miette!("`{name}`: `{v}` isn't a component's version: {e}"))
    });
    let version = version.transpose()?;
    let missing = format!("`{}` isn't installed", Program::Installed(named.clone()));
    let mut found = store()?.find(&name, version.as_ref());
    if found.is_none() && offer::component(&name, version.as_ref(), missing.clone())? {
        found = store()?.find(&name, version.as_ref());
    }
    let Some(found) = found else {
        return Err(miette!(
            help = format!(
                "install it with `comline component add {name} --from <repository>`, or from a \
                 file; `comline component list` shows what's installed"
            ),
            "{missing}"
        ));
    };
    let wasm = found.wasm().map_err(|e| {
        miette!(
            help = "add it again to repair it: `comline component add`",
            "{e}"
        )
    })?;
    External::wasm(name.as_str(), &wasm, timeout)
}

/// What's installed for `language` in place of the built-in generator, whose
/// version is `builtin`.
pub fn default_generator(language: &str, builtin: Option<&str>) -> Result<Option<Program>> {
    default("generator", builtin, |store, builtin| {
        store.default_generator(language, builtin)
    })
}

/// [`default_generator`] in place of this binary's own.
pub fn default_for_target(language: &str) -> Result<Option<Program>> {
    let builtin = generator_registry();
    let builtin = builtin.generators().find(|g| g.language == language);
    default_generator(language, builtin.map(|g| g.version))
}

/// What's installed for `format` in place of the built-in renderer.
pub fn default_renderer(format: &str, builtin: Option<&str>) -> Result<Option<Program>> {
    default("renderer", builtin, |store, builtin| {
        store.default_renderer(format, builtin)
    })
}

/// `key` is what names one in `comline.toml`.
fn default(
    key: &str,
    builtin: Option<&str>,
    choose: impl Fn(&Store, Option<&Version>) -> comline_components::Result<Option<Installed>>,
) -> Result<Option<Program>> {
    let Some(store) = usable() else {
        return Ok(None);
    };
    let builtin = builtin
        .map(Version::parse)
        .transpose()
        .map_err(|e| miette!("a built-in generator or renderer has no proper version: {e}"))?;
    let found = choose(&store, builtin.as_ref()).map_err(|e| {
        miette!(
            help = format!(
                "name the one to use in comline.toml, like `{key} = {{ name = \"acme/{key}\" }}`"
            ),
            "{e}"
        )
    })?;
    Ok(found.map(|c| {
        Program::Installed(program::Installed {
            name: c.manifest.name.to_string(),
            version: Some(c.manifest.version.to_string()),
        })
    }))
}

/// Every generator a target can get without naming one, built in or installed:
/// for what each supports. Only the built-in ones generate from here.
pub fn generators() -> Registry {
    let builtin = generator_registry();
    let Some(store) = usable() else {
        return builtin;
    };
    let (registry, problems) = store.generators(&builtin);
    // The others were warned about already.
    let ambiguous = |e: &Error| matches!(e, Error::Ambiguous { .. });
    warn(&problems.into_iter().filter(ambiguous).collect::<Vec<_>>());
    registry
}
