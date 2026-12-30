//! What the numbers in a trace are called.
//!
//! A trace has no schema in it, only a digest of the ones its process was built
//! with. A call's name is looked up in the schemas with that digest: the package's
//! working tree, or a version in its history. Any other schemas could give the same
//! numbers other names, so they aren't used.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use comline_codegen::config::{self, ComlineToml, DeclaredLang, Overrides, ResolvedTarget};
use comline_codegen::protocol::GenerateRequest;
use comline_codegen::request::{self, PackageVersion};
use comline_codegen::{connections, facts, sets, stdlib};
use comline_codegen_pipeline::versions::{facts_for, version_from_commit, FactsSource};
use comline_core::package::build::cas::storage::Hash;
use comline_core::package::build::compile_package_without_fetching;
use comline_core::schema::ir::frozen::schema_ir_hash;
use comline_core::schema::ir::frozen::unit::FrozenUnit;
use comline_core::schema::ir::frozen::unit_items;
use miette::Result;
use tracing::subscriber::{with_default, NoSubscriber};

use crate::commands::core_err;
use crate::history;
use crate::trace::watch::Name;

/// The names of some packages' calls, for each of their versions.
#[derive(Debug, Default)]
pub struct Names {
    packages: Vec<PathBuf>,

    known: HashMap<u64, Rc<Schemas>>,

    /// Digests nothing here has. Not looked for twice: that goes through the whole
    /// history.
    unknown: HashSet<u64>,

    /// The versions of the history that were read already.
    read: HashSet<Hash>,
}

/// What a connection's numbers mean, for the schemas it was built with.
#[derive(Debug, Default, PartialEq)]
pub struct Schemas {
    protocols: Vec<Protocol>,
}

#[derive(Debug, Clone, PartialEq)]
struct Protocol {
    /// `None` for one that has a connection to itself, whose calls don't say which
    /// protocol they're for.
    number: Option<u16>,

    name: String,

    /// By the number a call carries.
    functions: BTreeMap<u16, String>,

    /// The errors its schema declares, by the number a reply carries.
    errors: Rc<BTreeMap<u16, String>>,
}

impl Names {
    /// The names in these packages. Without any, there are none.
    pub fn new(packages: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            packages: packages.into_iter().collect(),
            ..Self::default()
        }
    }

    /// The schemas with the digest `hash`. `None` when no package has such.
    pub fn find(&mut self, hash: u64) -> Option<Rc<Schemas>> {
        if self.unknown.contains(&hash) {
            return None;
        }
        if !self.known.contains_key(&hash) {
            // What a package's compile has to say isn't about the trace.
            with_default(NoSubscriber::default(), || self.look_for(hash));
        }
        let found = self.known.get(&hash).cloned();
        if found.is_none() {
            self.unknown.insert(hash);
        }
        found
    }

    /// Reads the packages until it finds `hash`: each one's working tree as it is
    /// now, then its history from the newest version. A version that can't be read has
    /// no names to give.
    fn look_for(&mut self, hash: u64) {
        for package in self.packages.clone() {
            if let Ok(schemas) = working_tree(&package) {
                self.known.extend(schemas);
            }
            if self.known.contains_key(&hash) {
                return;
            }

            for entry in history::load(&package).unwrap_or_default() {
                if !self.read.insert(entry.hash) {
                    continue;
                }
                if let Ok(schemas) = built(&package, &entry) {
                    self.known.extend(schemas);
                }
                if self.known.contains_key(&hash) {
                    return;
                }
            }
        }
    }
}

impl Schemas {
    /// The name of a call, `Orders.place`. `None` when these schemas have no such,
    /// or can't tell which it is.
    pub fn call(&self, protocol: Option<u16>, function: u16) -> Option<Name> {
        let (protocol, function) = self.function(protocol, function)?;
        Some(Name::Known {
            protocol: protocol.name.clone(),
            function: function.into(),
        })
    }

    /// The name of an error that a call's reply carried.
    pub fn error(&self, protocol: Option<u16>, function: u16, error: u16) -> Option<&str> {
        let (protocol, _) = self.function(protocol, function)?;
        protocol.errors.get(&error).map(String::as_str)
    }

    fn function(&self, protocol: Option<u16>, function: u16) -> Option<(&Protocol, &str)> {
        let mut found = self
            .protocols
            .iter()
            .filter(|p| p.number == protocol)
            .filter_map(|p| Some((p, p.functions.get(&function)?.as_str())));
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }
}

/// The schemas as they are now, by their digests.
fn working_tree(package: &Path) -> Result<Vec<(u64, Rc<Schemas>)>> {
    let context = compile_package_without_fetching(package)
        .map_err(|e| core_err("compiling the package", e))?;
    let units = context.config_frozen.as_deref().unwrap_or_default();
    let dependencies = context.dependency_configs.iter().flat_map(|(_, u)| u);
    let declared_wire = request::wire_declarations(units.iter().chain(dependencies));
    let provenance = request::live_provenance(&context);

    let version = PackageVersion {
        name: "",
        version: "",
        schemas: &request::live_schemas(&context),
        dependencies: &request::dependency_names(&provenance),
        provenance: &provenance,
        config: units,
        declared_wire: &declared_wire,
        connection_sets: &sets::live(&context),
    };
    schemas_of(package, &version, |request| {
        facts_for(package, &context, request, &FactsSource::WorkingTree)
    })
}

/// The schemas of a version in the package's history, by their digests.
fn built(package: &Path, entry: &history::Entry) -> Result<Vec<(u64, Rc<Schemas>)>> {
    let store = history::open_store(package)?;
    let commit = &entry.commit;
    let version = version_from_commit(&store, &commit.version, commit, &entry.hash)?;
    let configs = history::load_stored_configs(&store, commit)?;
    let dependencies = configs.dependencies.iter().flat_map(|(_, units)| units);
    let declared_wire = request::wire_declarations(configs.own.iter().chain(dependencies));

    let failed = |e: eyre::Report| core_err("reading the version's facts", e);
    schemas_of(package, &version.package("", &declared_wire), |request| {
        if !facts::needed_in(request) {
            return Ok(None);
        }
        let facts = comline_core::compat::facts_of_commit(&store, &entry.hash).map_err(failed)?;
        request::facts_from_core(&facts).map(Some).map_err(failed)
    })
}

/// What code generated from `version` numbers its calls with, by each digest that
/// such code may pass to a handshake.
fn schemas_of(
    package: &Path,
    version: &PackageVersion,
    facts_for: impl FnOnce(&GenerateRequest) -> Result<Option<facts::PackageFacts>>,
) -> Result<Vec<(u64, Rc<Schemas>)>> {
    let mut request = request::request(version, &any_target(package)?, BTreeMap::new())
        .map_err(|unmapped| core_err("the package's wire entries", unmapped))?;
    request.facts = facts_for(&request)?;

    let mut found: BTreeMap<u64, Schemas> = BTreeMap::new();
    let mut shared = Vec::new();
    for (namespace, units) in &request.schemas {
        if !connections::reached(request.packages(), namespace, "") {
            continue;
        }
        let errors = Rc::new(errors(units));
        let mut alone = Vec::new();
        for unit in units {
            let FrozenUnit::Protocol(protocol) = unit else {
                continue;
            };
            let unit_items::Protocol {
                name,
                parameters,
                functions,
                ..
            } = protocol;
            let Ok(addressing) =
                facts::addressing_in(&request, namespace, name, parameters, functions)
            else {
                continue;
            };
            let names = functions.iter().filter_map(|unit| match unit {
                FrozenUnit::Function(function) => Some(function.name.clone()),
                _ => None,
            });
            let on_connection = connections::on_connection_among(
                &request.schemas,
                request.packages(),
                &request.wire,
                parameters,
            );
            let protocol = Protocol {
                number: on_connection.then_some(addressing.protocol),
                name: shown_name(&request, namespace, name),
                functions: addressing.calls.into_iter().zip(names).collect(),
                errors: errors.clone(),
            };
            match on_connection {
                true => shared.push(protocol),
                false => alone.push(protocol),
            }
        }
        // A protocol with a connection to itself passes its own schema's.
        let schemas = found.entry(schema_ir_hash(units)).or_default();
        schemas.protocols.extend(alone);
    }

    // One on the package's connection passes the digest of them all, which leaves
    // `std`'s out where it's a package of its own. For a package with one schema,
    // it's that schema's.
    let digests: BTreeSet<u64> = [false, true]
        .map(|external_std| stdlib::split(&request.schemas, external_std).emitted)
        .iter()
        .map(|hashed| connections::connection_ir_hash(hashed))
        .collect();
    for digest in digests {
        let schemas = found.entry(digest).or_default();
        schemas.protocols.extend(shared.iter().cloned());
    }
    let found = found.into_iter();
    Ok(found.map(|(hash, s)| (hash, Rc::new(s))).collect())
}

/// A protocol's name, with its schema's when another has a protocol of that name.
fn shown_name(request: &GenerateRequest, namespace: &str, name: &str) -> String {
    let same = request.schemas.iter().flat_map(|(_, units)| units);
    let same = same.filter(|unit| matches!(unit, FrozenUnit::Protocol(p) if p.name == name));
    match same.count() {
        0 | 1 => name.to_string(),
        _ => format!("{namespace}::{name}"),
    }
}

fn errors(units: &[FrozenUnit]) -> BTreeMap<u16, String> {
    let errors = units.iter().filter_map(|unit| match unit {
        FrozenUnit::Error(error) => Some((error.ordinal, error.name.clone())),
        _ => None,
    });
    errors.collect()
}

/// A request needs a target. The numbers are the same for all of them.
fn any_target(package: &Path) -> Result<ResolvedTarget> {
    let rust = DeclaredLang {
        language: "rust".into(),
        lang_version: "1.85.0".into(),
    };
    config::resolve(
        &ComlineToml::default(),
        &[rust],
        package,
        &Overrides::default(),
    )
    .ok()
    .and_then(|targets| targets.into_iter().next())
    .ok_or_else(|| miette::miette!("no target to number the calls for"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protocol(number: Option<u16>, name: &str, functions: &[&str]) -> Protocol {
        let functions = functions.iter().map(|name| name.to_string());
        Protocol {
            number,
            name: name.into(),
            functions: (0..).zip(functions).collect(),
            errors: Rc::default(),
        }
    }

    /// A call that doesn't say its protocol has a name only if one could have made it.
    #[test]
    fn a_call_is_named_only_when_its_clear_which_it_is() {
        let schemas = Schemas {
            protocols: vec![
                protocol(Some(0), "Orders", &["place"]),
                protocol(None, "Link", &["send"]),
                protocol(None, "Legacy", &["ping", "reset"]),
            ],
        };
        let call = |protocol, function| {
            let name = schemas.call(protocol, function);
            name.map(|name| name.to_string())
        };
        assert_eq!(call(Some(0), 0).as_deref(), Some("Orders.place"));
        assert_eq!(call(Some(0), 1), None);
        assert_eq!(call(None, 0), None, "`send` or `ping`");
        assert_eq!(call(None, 1).as_deref(), Some("Legacy.reset"));
    }
}
