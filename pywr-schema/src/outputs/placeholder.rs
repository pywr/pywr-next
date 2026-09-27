#[cfg(feature = "core")]
use crate::SchemaError;
use crate::meta::NamedMeta;
use crate::visit::VisitReferences;
use pywr_schema_macros::{PywrVisitPaths, skip_serializing_none};
use schemars::JsonSchema;

#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Default, JsonSchema, PywrVisitPaths)]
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
