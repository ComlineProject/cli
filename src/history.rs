//! The package's build history, from `comline-codegen-pipeline`, with its
//! preconditions (nothing built, a store this comline can't use) as the
//! CLI's own errors: exit 2, with the store's help.

use std::path::Path;

use comline_codegen_pipeline::history;
use comline_core::package::build::cas::ObjectStore;
use miette::Result;

use crate::error;

pub use history::{
    load_config, load_provenance, load_schemas, load_stored_configs, resolve, Entry,
};

/// Refuse to use a `.comline/` store this comline can't read or write. See
/// [`history::ensure_readable`].
pub fn ensure_readable(work_dir: &Path) -> Result<()> {
    history::ensure_readable(work_dir).map_err(error::from_pipeline)
}

/// The object store of `work_dir`, after [`ensure_readable`].
pub fn open_store(work_dir: &Path) -> Result<ObjectStore> {
    history::open_store(work_dir).map_err(error::from_pipeline)
}

/// The whole commit chain for `work_dir`, newest-first.
pub fn load(work_dir: &Path) -> Result<Vec<Entry>> {
    history::load(work_dir).map_err(error::from_pipeline)
}
