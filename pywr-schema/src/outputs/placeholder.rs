#[cfg(feature = "core")]
use crate::SchemaError;
use crate::meta::NamedMeta;
use crate::visit::VisitReferences;
use pywr_schema_macros::{PywrVisitPaths, skip_serializing_none};
use schemars::JsonSchema;

/// A stand-in for an output that is defined elsewhere, such as in another model file that is combined with this one.
///
/// It writes nothing. It keeps the model file valid while the output is defined elsewhere, and is
/// replaced by the output of the same name when the two networks are combined. Running a model
/// that still holds a placeholder output is an error.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitPaths)]
#[serde(deny_unknown_fields)]
pub struct PlaceholderOutput {
    pub meta: NamedMeta,
}

/// A placeholder names no metric set, and its own name is a definition.
impl VisitReferences for PlaceholderOutput {}

#[cfg(feature = "core")]
impl PlaceholderOutput {
    pub fn add_to_network(&self) -> Result<(), SchemaError> {
        Err(SchemaError::PlaceholderOutputNotAllowed {
            name: self.meta.name.clone(),
        })
    }
}
