//! `comline component` — the generators and documentation renderers installed
//! on this machine (docs: proposals/components).
//!
//! Each is a `.wasm` in the store `comline_components` keeps, which other
//! tools read too. Adding one runs it once, in the sandbox, to ask what it is;
//! a native executable is refused before anything runs.

use std::io::Write as _;
use std::path::Path;

use comline_codegen::protocol::{check_description, Description};
use comline_components::{default_root, Digest, Installed, Listing, Name, New, Store};
use miette::{miette, IntoDiagnostic, Result, WrapErr};
use serde_json::json;

use crate::external::{External, DEFAULT_TIMEOUT};
use crate::ui;

/// Characters of a hash shown in the list, after `blake3:`.
const SHORT_HASH: usize = 12;

/// `comline component add <file> --name <name> [--symbols <file>]`.
pub fn add(file: &Path, name: &str, symbols: Option<&Path>) -> Result<()> {
    let name = parse_name(name)?;
    let wasm = read(file)?;
    // Before anything else, so that a failure here installs nothing.
    let symbols = symbols.map(read).transpose()?;

    let store = store()?;
    let hash = Digest::of(&wasm);
    let before = store.list();
    let known = before.components.iter().any(|c| c.manifest.hash == hash);

    // The bytes just read are what runs, what's asked and what's installed.
    let description = External::wasm(name.as_str(), &wasm, DEFAULT_TIMEOUT)?.describe()?;
    let installed = store
        .install(New {
            name,
            wasm: &wasm,
            description,
            symbols: None,
            source: None,
        })
        .map_err(report)?;
    let title = title(&installed);
    ui::success(if known {
        format!("{title} is already installed")
    } else {
        format!("Installed {title}")
    });
    ui::detail(offers(&installed.manifest.description));
    ui::detail(installed.manifest.hash.to_string());

    if let Some(symbols) = symbols {
        store
            .add_symbols(&installed, &symbols)
            .map_err(|e| miette!(help = "the component itself is installed", "{e}"))?;
        ui::detail("with its debug symbols");
    } else if !installed.has_symbols() {
        ui::note("  no debug symbols: add it again with `--symbols <file>` to install them");
    }
    Ok(())
}

/// `comline component list [--json]`.
pub fn list(json: bool) -> Result<()> {
    let Listing {
        components,
        problems,
    } = store()?.list();
    for problem in &problems {
        ui::warn(problem.to_string());
    }

    let mut out = anstream::stdout().lock();
    if json {
        let components: Vec<_> = components.iter().map(as_json).collect();
        let problems: Vec<_> = problems.iter().map(ToString::to_string).collect();
        let report = json!({ "components": components, "problems": problems });
        let text = serde_json::to_string_pretty(&report).into_diagnostic()?;
        return writeln!(out, "{text}").into_diagnostic();
    }
    if components.is_empty() {
        ui::note("No components installed");
        return Ok(());
    }
    write!(out, "{}", render(&components)).into_diagnostic()
}

/// `comline component remove <name> [--version <version>]`.
pub fn remove(name: &str, version: Option<&str>) -> Result<()> {
    let name = parse_name(name)?;
    let store = store()?;
    let mut found = store.list().components;
    found.retain(|c| c.manifest.name == name);
    let versions: Vec<String> = found
        .iter()
        .map(|c| c.manifest.version.to_string())
        .collect();
    let versions = versions.join(", ");
    if found.is_empty() {
        return Err(miette!(
            help = "`comline component list` shows what is",
            "`{name}` isn't installed"
        ));
    }
    if let Some(version) = version {
        found.retain(|c| c.manifest.version.to_string() == version);
    }
    let component = match found.as_slice() {
        [one] => one,
        [] => {
            return Err(miette!(
                help = format!("installed: {versions}"),
                "`{name}` {} isn't installed",
                version.unwrap_or_default()
            ))
        }
        _ => {
            return Err(miette!(
                help = "say which with `--version`",
                "`{name}` is installed in several versions: {versions}"
            ))
        }
    };
    store.remove(component).map_err(report)?;
    ui::success(format!("Removed {}", title(component)));
    Ok(())
}

fn store() -> Result<Store> {
    default_root().map(Store::at).ok_or_else(|| {
        miette!(
            help = format!(
                "set {} to the directory to use",
                comline_components::COMPONENTS_ENV
            ),
            "there's nowhere to keep components: no home directory is known"
        )
    })
}

fn report(e: comline_components::Error) -> miette::Report {
    use comline_components::Error;
    match e {
        Error::VersionTaken { ref name, .. } => miette!(
            help = format!("remove it first: `comline component remove {name}`"),
            "{e}"
        ),
        _ => miette!("{e}"),
    }
}

fn parse_name(name: &str) -> Result<Name> {
    name.parse().map_err(|e: String| miette!("{e}"))
}

fn read(file: &Path) -> Result<Vec<u8>> {
    std::fs::read(file)
        .into_diagnostic()
        .wrap_err_with(|| format!("couldn't read `{}`", file.display()))
}

fn title(component: &Installed) -> String {
    let manifest = &component.manifest;
    format!("{} {}", manifest.name, manifest.version)
}

/// What a component does, for a reader: `generates rust 1.85.0 or later`.
fn offers(description: &Description) -> String {
    let mut parts: Vec<String> = Vec::new();
    for language in &description.languages {
        parts.push(format!(
            "generates {} {} or later",
            language.id, language.versions.floor
        ));
    }
    for renderer in &description.renderers {
        parts.push(format!("renders {}", renderer.id));
    }
    parts.join(", ")
}

/// One line per component, in columns: name, version, hash, what it offers,
/// then what's worth knowing about it.
fn render(components: &[Installed]) -> String {
    let rows: Vec<[String; 5]> = components
        .iter()
        .map(|c| {
            let manifest = &c.manifest;
            let mut notes = Vec::new();
            if c.has_symbols() {
                notes.push("with symbols");
            }
            if c.shared {
                notes.push("shared");
            }
            if check_description(manifest.name.as_str(), &manifest.description).is_err() {
                notes.push("needs another version of comline");
            }
            [
                manifest.name.to_string(),
                manifest.version.to_string(),
                format!("blake3:{}", &manifest.hash.hex()[..SHORT_HASH]),
                offers(&manifest.description),
                notes.join(", "),
            ]
        })
        .collect();
    let width = |column: usize| rows.iter().map(|r| r[column].chars().count()).max();
    let [name, version, hash, offer] = [0, 1, 2, 3].map(|c| width(c).unwrap_or(0));
    let mut out = String::new();
    for [n, v, h, o, notes] in &rows {
        let line = format!("{n:<name$}  {v:<version$}  {h:<hash$}  {o:<offer$}  {notes}");
        out += line.trim_end();
        out += "\n";
    }
    out
}

fn as_json(component: &Installed) -> serde_json::Value {
    let mut value = serde_json::to_value(&component.manifest).expect("a manifest is plain data");
    // How the manifest is stored, which is no concern of a reader's.
    value.as_object_mut().expect("a struct").remove("manifest");
    value["path"] = json!(component.dir());
    value["symbols_installed"] = json!(component.has_symbols());
    value["shared"] = json!(component.shared);
    value
}
