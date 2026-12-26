//! `comline component` — the generators and documentation renderers installed
//! on this machine (docs: proposals/components).
//!
//! Each is a `.wasm` in the store `comline_components` keeps, which other
//! tools read too. Adding one runs it once, in the sandbox, to ask what it is;
//! a native executable is refused before anything runs.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use comline_codegen::protocol::{check_description, Description};
use comline_components::{Digest, Installed, Listing, Manifest, Name, New, Store};
use miette::{miette, IntoDiagnostic, Result, WrapErr};
use semver::Version;
use serde_json::json;

use crate::components::store;
use crate::external::{External, DEFAULT_TIMEOUT};
use crate::release::{shown_size, Archived, Release, Source};
use crate::trust::{self, Standing};
use crate::ui;

/// Characters of a hash shown in the list, after `blake3:`.
const SHORT_HASH: usize = 12;

/// What `comline component add` is given.
pub struct Add {
    pub component: String,
    pub version: Option<String>,
    pub from: Option<String>,
    pub hash: Option<String>,
    pub name: Option<String>,
    /// `--symbols`, with a file or alone.
    pub symbols: Option<Option<PathBuf>>,
}

/// A component to install, wherever it comes from.
struct Ready {
    name: Name,
    wasm: Vec<u8>,
    /// What its release says it is.
    stated: Option<Manifest>,
    /// The repository it was downloaded from.
    repository: Option<String>,
    symbols: Option<Vec<u8>>,
}

/// `comline component add <name|file>`.
pub fn add(add: Add) -> Result<()> {
    // No file of a component is called like one: a name has no extension.
    match add.component.parse::<Name>() {
        Ok(name) if !Path::new(&add.component).is_file() => add_released(&name, &add),
        _ => add_file(&add),
    }
}

/// Installs a release of `name`.
fn add_released(name: &Name, add: &Add) -> Result<()> {
    if add.name.is_some() || matches!(add.symbols, Some(Some(_))) {
        return Err(miette!(
            help = "a file is a path, like `./go.wasm`. Without a file, `--symbols` downloads them",
            "`--name` and a file for `--symbols` are for a component installed from a file"
        ));
    }
    let version = add.version.as_deref().map(Version::parse).transpose();
    let version = version.map_err(|e| miette!("`--version` isn't a version: {e}"))?;
    let expected = expected(add.hash.as_deref())?;

    let source = Source::of(name, add.from.as_deref())?;
    let release = look(name, &source, version.as_ref())?;
    check_expected(expected.as_ref(), &release.manifest.hash)?;
    download(release, add.symbols.is_some())
}

/// The release of `name` in `source`: exactly `version`, or the newest.
fn look(name: &Name, source: &Source, version: Option<&Version>) -> Result<Release> {
    let looking = ui::spinner(format!("looking for {name} in {source}"));
    let release = source.release(version);
    ui::finish_spinner(looking);
    let release = release?;
    if let Some(newer) = &release.passed_over {
        ui::note(format!("not the newest: this comline can't use {newer}"));
    }
    Ok(release)
}

/// `comline component update [<name>] [--hash <hash>]`.
pub fn update(name: Option<&str>, hash: Option<&str>) -> Result<()> {
    let only = name.map(parse_name).transpose()?;
    let expected = expected(hash)?;
    let store = store()?;
    let Listing {
        components,
        problems,
    } = store.list();
    for problem in &problems {
        ui::warn(problem.to_string());
    }
    let mut names: Vec<&Name> = components.iter().map(|c| &c.manifest.name).collect();
    names.dedup();
    if let Some(only) = &only {
        names.retain(|name| *name == only);
        if names.is_empty() {
            return Err(not_installed(only));
        }
    } else if names.is_empty() {
        ui::note("No components installed");
    }

    // One that can't be updated doesn't keep the others from it.
    let mut failed = None;
    for name in names {
        if components
            .iter()
            .any(|c| c.manifest.name == *name && c.linked.is_some())
        {
            ui::note(format!("{name} is your local build: skipped"));
            continue;
        }
        let mut versions = components.iter().filter(|c| c.manifest.name == *name);
        let from = versions.find_map(|c| c.manifest.repository.as_deref());
        if from.is_none() && !name.is_official() {
            if only.is_some() {
                return Err(miette!(
                    help = format!(
                        "say which repository releases it, once: `comline component add {name} \
                         --from <https address>`"
                    ),
                    "`{name}` was installed from a file, so where to look for a newer one isn't known"
                ));
            }
            ui::note(format!("{name} was installed from a file: skipped"));
            continue;
        }
        if let Err(e) = update_one(&store, name, from, expected.as_ref()) {
            match failed {
                None => failed = Some(e),
                Some(_) => ui::warn(format!("`{name}`: {e}")),
            }
        }
    }
    failed.map_or(Ok(()), Err)
}

/// Installs the newest release of `name`, if it's newer than what's installed.
/// The older version stays: a project may name it.
fn update_one(
    store: &Store,
    name: &Name,
    from: Option<&str>,
    expected: Option<&Digest>,
) -> Result<()> {
    // Comline's own come from its repositories, whatever the store says.
    let source = Source::of(name, from.filter(|_| !name.is_official()))?;
    let release = look(name, &source, None)?;
    let Some(current) = store.find(name, None) else {
        return Err(not_installed(name));
    };
    let old = &current.manifest;
    let usable = check_description(name.as_str(), &old.description).is_ok();
    if usable
        && release
            .manifest
            .version
            .cmp_precedence(&old.version)
            .is_le()
    {
        ui::success(format!("{} is the newest", title(&current)));
        return Ok(());
    }
    check_expected(expected, &release.manifest.hash)?;
    download(release, current.has_symbols())?;
    ui::note(format!(
        "  {} stays installed, for projects that name it: `comline component remove {name} \
         --version {}` removes it",
        old.version, old.version
    ));
    Ok(())
}

/// `release` as it's installed already, undamaged.
fn intact(release: &Release) -> Result<Option<Installed>> {
    let manifest = &release.manifest;
    let found = store()?.find(&manifest.name, Some(&manifest.version));
    Ok(found.filter(|c| c.manifest.hash == manifest.hash && c.wasm().is_ok()))
}

/// Downloads what isn't here yet of `release`, `with_symbols` or not, and
/// installs it. Whether it may be is settled before.
pub fn download(release: Release, with_symbols: bool) -> Result<()> {
    let installed = intact(&release)?;
    let manifest = &release.manifest;
    let downloading = |what: &str, size: String| {
        let (name, version) = (&manifest.name, &manifest.version);
        ui::spinner(format!("downloading {name} {version}{what}{size}"))
    };
    let wasm = match &installed {
        Some(installed) => installed.wasm().map_err(report)?,
        None => {
            let shown = downloading("", format!(" ({})", shown_size(release.size())));
            let wasm = release.component();
            ui::finish_spinner(shown);
            wasm?
        }
    };
    let symbols = if with_symbols && !installed.as_ref().is_some_and(Installed::has_symbols) {
        let shown = downloading("'s debug symbols", String::new());
        let symbols = release.symbols();
        ui::finish_spinner(shown);
        Some(symbols?)
    } else {
        None
    };
    install(Ready {
        name: manifest.name.clone(),
        wasm,
        stated: Some(release.manifest),
        repository: Some(release.repository),
        symbols,
    })
}

/// Installs a release's archive, or a `.wasm`.
fn add_file(add: &Add) -> Result<()> {
    if add.version.is_some() || add.from.is_some() {
        return Err(miette!(
            help = "a component's name is `<owner>/<name>`, like `comline/rust`",
            "`--version` and `--from` are for a component installed by its name, and `{}` isn't one",
            add.component
        ));
    }
    let (wasm, stated) = unpacked(Path::new(&add.component))?;
    // Before anything else, so that a failure here installs nothing.
    let symbols = match &add.symbols {
        None => None,
        Some(Some(file)) => Some(unpacked(file)?.0),
        Some(None) => {
            return Err(miette!(
                "`--symbols` needs the file they're in: `--symbols <file>`"
            ))
        }
    };
    check_expected(expected(add.hash.as_deref())?.as_ref(), &Digest::of(&wasm))?;
    let name = match (&add.name, &stated) {
        (Some(name), _) => parse_name(name)?,
        (None, Some(stated)) => stated.name.clone(),
        (None, None) => {
            return Err(miette!(
                help = "a release's archive has its name in it",
                "`{}` needs a name: `--name <owner>/<name>`",
                add.component
            ))
        }
    };
    install(Ready {
        name,
        wasm,
        stated,
        repository: None,
        symbols,
    })
}

/// The `.wasm` in `file`, alone or in a release's archive, and what the archive
/// says it is.
fn unpacked(file: &Path) -> Result<(Vec<u8>, Option<Manifest>)> {
    let bytes = read(file)?;
    if !Archived::is(&bytes) {
        return Ok((bytes, None));
    }
    let archived = Archived::read(&bytes).map_err(|e| miette!("`{}`: {e}", file.display()))?;
    Ok((archived.wasm, archived.manifest))
}

fn expected(hash: Option<&str>) -> Result<Option<Digest>> {
    let hash = hash.map(str::parse).transpose();
    hash.map_err(|e: String| miette!("{e}"))
}

fn check_expected(expected: Option<&Digest>, found: &Digest) -> Result<()> {
    match expected {
        Some(expected) if expected != found => Err(miette!(
            "its hash is {found}, not the {expected} that `--hash` asks for"
        )),
        _ => Ok(()),
    }
}

fn install(ready: Ready) -> Result<()> {
    let Ready {
        name,
        wasm,
        stated,
        repository,
        symbols,
    } = ready;
    let store = store()?;
    let hash = Digest::of(&wasm);
    let before = store.list();
    let mut before = before.components.iter();
    let known = before
        .clone()
        .any(|c| c.manifest.hash == hash && c.linked.is_none());
    let linked = before.any(|c| c.manifest.name == name && c.linked.is_some());

    // The bytes just read are what runs, what's asked and what's installed.
    let description = External::wasm(name.as_str(), &wasm, DEFAULT_TIMEOUT)?.describe()?;
    if let Some(stated) = &stated {
        let versions = description.languages.iter().map(|l| &l.version);
        let versions = versions.chain(description.renderers.iter().map(|r| &r.version));
        let version = stated.version.to_string();
        if stated.hash != hash
            || stated.description != description
            || !versions.into_iter().all(|v| *v == version)
        {
            return Err(miette!(
                "`{name}` isn't what its release says it is, so it wasn't installed"
            ));
        }
    }
    let installed = store
        .install(New {
            name,
            wasm: &wasm,
            description,
            symbols: stated.as_ref().and_then(|s| s.symbols),
            source: stated.as_ref().and_then(|s| s.source),
            repository,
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
        ui::note("  no debug symbols: add it again with `--symbols` to install them");
    }
    let name = &installed.manifest.name;
    if linked {
        ui::note(format!(
            "  your local build is used in its place, until `comline component unlink {name}`"
        ));
    } else if trust::standing(&installed)? == Standing::Unsafe {
        ui::warn(format!(
            "`{name}` is unsafe: it isn't Comline's own, and nobody checked it. Nothing uses it \
             until you trust it, and you'll be asked the first time"
        ));
    }
    Ok(())
}

/// `comline component trust <name> [--version <version>] [--hash <hash>]`.
pub fn trust(name: &str, version: Option<&str>, hash: Option<&str>) -> Result<()> {
    let name = parse_name(name)?;
    let expected = expected(hash)?;
    let mut found = store()?.list().components;
    found.retain(|c| c.manifest.name == name);
    if found.iter().any(|c| c.linked.is_some()) {
        ui::success(format!("{name} is your local build, and needs no trust"));
        return Ok(());
    }
    if let Some(version) = version {
        found.retain(|c| c.manifest.version.to_string() == version);
    }
    // The newest first, unless the hash says which.
    let this = |c: &&Installed| expected.is_none_or(|hash| c.manifest.hash == hash);
    match (found.iter().find(this), found.first()) {
        (Some(component), _) => trust::trust_component(component, expected.is_some()),
        (None, Some(other)) => check_expected(expected.as_ref(), &other.manifest.hash),
        (None, None) => Err(not_installed(&name)),
    }
}

/// `comline component link <file> --name <name>`.
pub fn link(file: &Path, name: &str) -> Result<()> {
    let name = parse_name(name)?;
    if name.is_official() {
        return Err(miette!(
            help =
                "give your build a name of its own, like `me/rust`, and name that in comline.toml",
            "`{name}` is a name for Comline's own"
        ));
    }
    let wasm = read(file)?;
    let description = External::wasm(name.as_str(), &wasm, DEFAULT_TIMEOUT)?.describe()?;
    let linked = store()?
        .link(name.clone(), file, &wasm, description)
        .map_err(report)?;
    trust::link(&name, linked.linked.as_deref())?;
    ui::success(format!("Linked {} to {}", title(&linked), file.display()));
    ui::detail(offers(&linked.manifest.description));
    ui::note(format!(
        "  it's used from there, as you last built it, until `comline component unlink {name}`"
    ));
    Ok(())
}

/// `comline component unlink <name>`.
pub fn unlink(name: &str) -> Result<()> {
    let name = parse_name(name)?;
    let store = store()?;
    let was = store.unlink(&name).map_err(report)?;
    trust::link(&name, None)?;
    if !was {
        return Err(miette!(
            help = "`comline component list` shows what is",
            "`{name}` isn't linked"
        ));
    }
    ui::success(format!("Unlinked {name}"));
    if let Some(installed) = store.find(&name, None) {
        ui::note(format!("  {} is used again", title(&installed)));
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

    let mut known = Vec::new();
    for component in components {
        let standing = trust::standing(&component)?;
        known.push((component, standing));
    }
    let components = known;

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
    let linked = found.iter().any(|c| c.linked.is_some());
    found.retain(|c| c.linked.is_none());
    if linked && found.is_empty() {
        return Err(miette!(
            help = format!("`comline component unlink {name}`"),
            "`{name}` isn't installed, but linked to your local build"
        ));
    }
    let versions: Vec<String> = found
        .iter()
        .map(|c| c.manifest.version.to_string())
        .collect();
    let versions = versions.join(", ");
    if found.is_empty() {
        return Err(not_installed(&name));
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

fn not_installed(name: &Name) -> miette::Report {
    miette!(
        help = "`comline component list` shows what is",
        "`{name}` isn't installed"
    )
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

pub fn title(component: &Installed) -> String {
    let manifest = &component.manifest;
    format!("{} {}", manifest.name, manifest.version)
}

/// What a component does, for a reader: `generates rust 1.85.0 or later`.
pub fn offers(description: &Description) -> String {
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
fn render(components: &[(Installed, Standing)]) -> String {
    let rows: Vec<[String; 5]> = components
        .iter()
        .map(|(c, standing)| {
            let manifest = &c.manifest;
            let mut notes = Vec::new();
            let linked = c.linked.as_ref();
            let linked = linked.map(|file| format!("local build: {}", file.display()));
            notes.extend(linked.as_deref());
            if *standing == Standing::Unsafe {
                notes.push("unsafe");
            }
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

fn as_json((component, standing): &(Installed, Standing)) -> serde_json::Value {
    let mut value = serde_json::to_value(&component.manifest).expect("a manifest is plain data");
    // How the manifest is stored, which is no concern of a reader's.
    value.as_object_mut().expect("a struct").remove("manifest");
    value["path"] = json!(component.linked.as_deref().unwrap_or(component.dir()));
    value["linked"] = json!(component.linked.is_some());
    value["trust"] = json!(standing);
    value["symbols_installed"] = json!(component.has_symbols());
    value["shared"] = json!(component.shared);
    value
}
