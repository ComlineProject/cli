//! A component's releases, as the git repository that makes it publishes them
//! (docs: proposals/components).
//!
//! A version is a tag, `generator-v<version>`, and its files are beside it where
//! GitHub and Forgejo keep a release's. One of them, `comline-gen-<name>.json`,
//! says what the release is: the manifest a component is installed with, and
//! each archive's file and size. Everything else is checked against it.
//!
//! What this doesn't say is whether to trust a component: that's `crate::trust`,
//! which takes only [`is_official`] from here.

use std::fmt;
use std::io::{Cursor, Read};
use std::process::Command;

use comline_codegen::protocol::check_description;
use comline_components::{Digest, Manifest, Name, MANIFEST_FORMAT};
use miette::{miette, Result};
use semver::Version;
use serde::Deserialize;

mod http;

/// What a release's tag has before the version.
const TAG: &str = "generator-v";
/// The most a release's `.json` can be. Comline's own are 7 KB.
const MANIFEST_MAX: u64 = 4 * 1024 * 1024;
/// The most an archive can be, packed or not: far more than Comline's own with
/// its symbols.
const WASM_MAX: u64 = 256 * 1024 * 1024;
/// How many releases are looked at for one this `comline` can use.
const LOOKED_AT: usize = 10;

/// The repository that a component is released from.
pub struct Source {
    name: Name,
    repository: String,
}

/// One release: what it is, and where its archives are.
pub struct Release {
    pub manifest: Manifest,
    archives: Archives,
    /// The address of the repository it's from.
    pub repository: String,
    /// The address its files are under.
    files: String,
    /// Why a newer one was passed over.
    pub passed_over: Option<String>,
}

#[derive(Deserialize)]
struct Archives {
    component: Archive,
    symbols: Option<Archive>,
}

#[derive(Deserialize)]
struct Archive {
    file: String,
    size: u64,
}

impl Source {
    /// Where `name` is released: Comline's own repository for `comline/…`, and
    /// what the user says, `from`, for anyone else's.
    pub fn of(name: &Name, from: Option<&str>) -> Result<Self> {
        let own = name.as_str().strip_prefix("comline/");
        let own = own.map(|short| format!("{}/comline-{short}", own_repositories()));
        let repository = match (&own, from) {
            (_, Some(from)) => repository(from)?,
            (Some(own), None) => own.clone(),
            (None, None) => {
                return Err(miette!(
                    help = format!(
                        "say which repository releases it: `comline component add {name} --from \
                         <https address>`"
                    ),
                    "`{name}` isn't one of Comline's own, so where it comes from isn't known"
                ))
            }
        };
        if own.is_some_and(|own| own != repository) {
            return Err(miette!(
                help = "pick another owner for it: Comline's own replace the generators built in",
                "`{name}` is a name for Comline's own, and `{repository}` doesn't release those"
            ));
        }
        Ok(Source {
            name: name.clone(),
            repository,
        })
    }

    /// The release of exactly `version`, or else the newest that this `comline`
    /// can use. A pre-release only by its version.
    pub fn release(&self, version: Option<&Version>) -> Result<Release> {
        let mut versions = self.versions()?;
        match version {
            Some(version) => versions.retain(|v| v == version),
            None => versions.retain(|v| v.pre.is_empty()),
        }
        versions.sort_by(|a, b| b.cmp(a));

        let mut unusable = None;
        for each in versions.iter().take(LOOKED_AT) {
            // A tag without the files is a release that isn't published yet.
            let Some(release) = self.read(each)? else {
                continue;
            };
            match check_description(self.name.as_str(), &release.manifest.description) {
                Ok(()) => {
                    return Ok(Release {
                        passed_over: unusable,
                        ..release
                    })
                }
                Err(why) => unusable = unusable.or(Some(format!("{each}: {why}"))),
            }
        }
        Err(match (unusable, version) {
            (Some(why), _) => miette!(
                help = "update comline, or pick another release with `--version`",
                "this comline can't use `{}` {why}",
                self.name
            ),
            (None, Some(version)) => {
                miette!("{self} has no release of `{}` {version}", self.name)
            }
            (None, None) => miette!("{self} has no release of `{}` yet", self.name),
        })
    }

    /// The versions tagged in the repository, published or not. `git` asks it,
    /// as it does for a package's dependencies.
    fn versions(&self) -> Result<Vec<Version>> {
        let pattern = format!("refs/tags/{TAG}*");
        let output = Command::new("git")
            .args([
                "-c",
                "core.fsmonitor=false",
                "ls-remote",
                "--tags",
                "--refs",
                "--",
            ])
            .args([&self.repository, &pattern])
            // A repository that isn't there looks like a private one, and git
            // would ask for a password.
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|e| {
                miette!(
                    "couldn't run `git` to list the versions: {e} (is it installed and on PATH?)"
                )
            })?;
        if !output.status.success() {
            return Err(miette!(
                help = "check the name and the network",
                "couldn't list the versions in {self}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(tagged(&String::from_utf8_lossy(&output.stdout)))
    }

    /// The release `version`, if its files are there.
    fn read(&self, version: &Version) -> Result<Option<Release>> {
        let files = format!("{}/releases/download/{TAG}{version}", self.repository);
        let short = self.name.as_str().rsplit('/').next().unwrap_or_default();
        let address = format!("{files}/comline-gen-{short}.json");
        let Some(bytes) = http::get(&address, MANIFEST_MAX)? else {
            return Ok(None);
        };
        self.parse(version, files, &bytes)
            .map(Some)
            .map_err(|why| miette!("`{address}` isn't a release this comline can read: {why}"))
    }

    fn parse(&self, version: &Version, files: String, bytes: &[u8]) -> Result<Release, String> {
        /// What says whether the rest can be read.
        #[derive(Deserialize)]
        struct Format {
            manifest: u32,
        }
        #[derive(Deserialize)]
        struct File {
            #[serde(flatten)]
            manifest: Manifest,
            archives: Archives,
        }
        let format: Format = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if format.manifest > MANIFEST_FORMAT {
            return Err("a newer comline is needed for it".into());
        }
        let File { manifest, archives } =
            serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if manifest.name != self.name || manifest.version != *version {
            return Err(format!(
                "it's for `{}` {}, not `{}` {version}",
                manifest.name, manifest.version, self.name
            ));
        }
        let named = [Some(&archives.component), archives.symbols.as_ref()];
        if let Some(odd) = named.into_iter().flatten().find(|a| !is_file_name(&a.file)) {
            return Err(format!("`{}` isn't a file's name", odd.file));
        }
        Ok(Release {
            manifest,
            archives,
            repository: self.repository.clone(),
            files,
            passed_over: None,
        })
    }
}

/// For a message: the repository's address.
impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.repository)
    }
}

impl Release {
    /// How much there is to download for the component itself.
    pub fn size(&self) -> u64 {
        self.archives.component.size
    }

    /// The component's `.wasm`, checked against its hash.
    pub fn component(&self) -> Result<Vec<u8>> {
        self.fetch(&self.archives.component, Some(self.manifest.hash))
    }

    /// Its debug symbols, checked too.
    pub fn symbols(&self) -> Result<Vec<u8>> {
        let archive = self.archives.symbols.as_ref().ok_or_else(|| {
            miette!(
                "the release of `{}` has no debug symbols",
                self.manifest.name
            )
        })?;
        self.fetch(archive, self.manifest.symbols)
    }

    fn fetch(&self, archive: &Archive, expected: Option<Digest>) -> Result<Vec<u8>> {
        let address = format!("{}/{}", self.files, archive.file);
        if archive.size > WASM_MAX {
            return Err(miette!(
                "`{address}` is too large: {}",
                shown_size(archive.size)
            ));
        }
        let bytes = http::get(&address, archive.size)?
            .ok_or_else(|| miette!("the release has no `{}`", archive.file))?;
        let wasm = Archived::read(&bytes)
            .map_err(|why| miette!("`{address}`: {why}"))?
            .wasm;
        let found = Digest::of(&wasm);
        match expected {
            Some(expected) if expected == found => Ok(wasm),
            Some(expected) => Err(miette!(
                "`{address}` isn't what its release says: its hash is {found}, not {expected}"
            )),
            None => Err(miette!("the release doesn't state the hash of `{address}`")),
        }
    }
}

/// What a release's archive holds: `<bin>/<bin>.wasm`, and the component's
/// manifest beside it, except with its symbols.
pub struct Archived {
    pub wasm: Vec<u8>,
    pub manifest: Option<Manifest>,
}

impl Archived {
    /// Whether these bytes are such an archive, and not the `.wasm` itself.
    pub fn is(bytes: &[u8]) -> bool {
        bytes.starts_with(&[0x1f, 0x8b])
    }

    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let unreadable = |e: std::io::Error| format!("couldn't unpack it: {e}");
        // Nothing is written: each file is read here, and up to a size.
        let unpacked = flate2::read::GzDecoder::new(Cursor::new(bytes)).take(WASM_MAX);
        let mut archive = tar::Archive::new(unpacked);
        let mut wasm = None;
        let mut manifest = None;
        for entry in archive.entries().map_err(unreadable)? {
            let mut entry = entry.map_err(unreadable)?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry.path().map_err(unreadable)?.into_owned();
            let is_manifest = path.file_name().is_some_and(|n| n == "component.json");
            let is_wasm = path.extension().is_some_and(|e| e == "wasm");
            if !is_manifest && !is_wasm {
                continue;
            }
            let mut contents = Vec::new();
            entry.read_to_end(&mut contents).map_err(unreadable)?;
            if is_manifest {
                let read = serde_json::from_slice(&contents)
                    .map_err(|e| format!("its component.json can't be read: {e}"))?;
                manifest = Some(read);
            } else if wasm.replace(contents).is_some() {
                return Err("it has more than one `.wasm`".into());
            }
        }
        Ok(Archived {
            wasm: wasm.ok_or("it has no `.wasm`")?,
            manifest,
        })
    }
}

/// `1.2 MB`, `584 KB`.
pub fn shown_size(bytes: u64) -> String {
    const KB: u64 = 1000;
    match bytes {
        0..KB => format!("{bytes} bytes"),
        KB..1_000_000 => format!("{} KB", bytes / KB),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

/// The versions in what `git ls-remote --tags` prints.
fn tagged(listing: &str) -> Vec<Version> {
    listing
        .lines()
        .filter_map(|line| line.split_once("refs/tags/")?.1.strip_prefix(TAG))
        .filter_map(|version| Version::parse(version).ok())
        .collect()
}

/// Whether this is one of Comline's own, downloaded from its repository. The name
/// alone says nothing: a file can have any.
pub fn is_official(manifest: &Manifest) -> bool {
    let own = Source::of(&manifest.name, None).ok();
    own.is_some_and(|own| manifest.repository.as_ref() == Some(&own.repository))
}

/// Where Comline's own repositories are. The tests have them on this machine:
/// a debug build can be told so, and a released one can't, since it's what
/// makes a component Comline's own.
fn own_repositories() -> String {
    let told = if cfg!(debug_assertions) {
        std::env::var("COMLINE_TEST_REPOSITORIES").ok()
    } else {
        None
    };
    told.unwrap_or_else(|| "https://github.com/ComlineProject".to_string())
}

/// A repository's address as it's used here: `https`, with a host and a path.
fn repository(from: &str) -> Result<String> {
    let address = from.trim_end_matches('/');
    let address = address.strip_suffix(".git").unwrap_or(address);
    let rest = address.strip_prefix("https://").or_else(|| {
        // Not encrypted, so only from this machine.
        let rest = address.strip_prefix("http://")?;
        http::is_local(rest).then_some(rest)
    });
    let plain = |c: char| c.is_ascii_alphanumeric() || "-._~/:%+".contains(c);
    match rest.and_then(|rest| rest.split_once('/')) {
        Some((host, path))
            if !host.is_empty() && !path.is_empty() && address.chars().all(plain) =>
        {
            Ok(address.to_string())
        }
        _ => Err(miette!(
            help = "like `https://github.com/acme/comline-go`, with no user name or password in it",
            "`{from}` isn't a repository's https address"
        )),
    }
}

/// Whether a release may name this file: nothing that leads elsewhere.
fn is_file_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-._+".contains(c);
    !name.is_empty() && !name.starts_with('.') && name.chars().all(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(name: &str) -> Name {
        name.parse().unwrap()
    }

    #[test]
    fn comlines_own_come_from_its_own_repositories() {
        let rust = Source::of(&name("comline/rust"), None).unwrap();
        assert_eq!(
            rust.to_string(),
            "https://github.com/ComlineProject/comline-rust"
        );
        let same = Some("https://github.com/ComlineProject/comline-rust.git/");
        assert!(Source::of(&name("comline/rust"), same).is_ok());

        let elsewhere = Some("https://github.com/acme/comline-rust");
        let refused = Source::of(&name("comline/rust"), elsewhere).err().unwrap();
        assert!(refused.to_string().contains("a name for Comline's own"));
        assert!(Source::of(&name("acme/rust"), elsewhere).is_ok());
        assert!(Source::of(&name("acme/rust"), None).is_err());
    }

    #[test]
    fn an_address_is_https_and_nothing_else() {
        for good in [
            "https://github.com/acme/comline-go",
            "https://git.acme.internal:8443/tools/go/",
            "http://127.0.0.1:8080/acme/go",
        ] {
            assert!(repository(good).is_ok(), "{good}");
        }
        for bad in [
            "http://github.com/acme/comline-go",
            "http://127.0.0.1.evil.com/acme/go",
            "http://localhost@evil.com/acme/go",
            "https://user:secret@github.com/acme/go",
            "https://github.com",
            "https:///acme/go",
            "https://github.com/acme/go?x=1",
            "ext::sh -c id",
            "--upload-pack=id",
            "../go",
        ] {
            assert!(repository(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn versions_are_the_tags_that_are_one() {
        let listing = "a\trefs/tags/generator-v0.1.0\nb\trefs/tags/generator-v0.2.0-rc.1\n\
                       c\trefs/tags/generator-vnext\nd\trefs/tags/v3.0.0\n";
        let versions: Vec<String> = tagged(listing).iter().map(ToString::to_string).collect();
        assert_eq!(versions, ["0.1.0", "0.2.0-rc.1"]);
    }

    #[test]
    fn a_release_names_files_and_no_paths() {
        assert!(is_file_name("comline-gen-rust.tar.gz"));
        for bad in ["", "..", "../x", "a/b", ".hidden", "a?b", "a b"] {
            assert!(!is_file_name(bad), "{bad}");
        }
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!(shown_size(12), "12 bytes");
        assert_eq!(shown_size(598_314), "598 KB");
        assert_eq!(shown_size(5_270_563), "5.3 MB");
    }
}
