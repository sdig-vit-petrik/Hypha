//! Load parameters from TOML text through the production file loader.

use hypha_core::parameters::{ParameterLoadError, Parameters};
use hypha_testkit::TempDir;

/// Write `source` to a fresh file called `name` and load it. The file is
/// removed again, so the returned error names a path that no longer exists.
pub(crate) fn from_text(source: &str, name: &str) -> Result<Parameters, ParameterLoadError> {
    Parameters::from_toml_file(&TempDir::new("hypha_core_text").write(name, source))
}
