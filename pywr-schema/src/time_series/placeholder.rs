use crate::VisitPaths;
use crate::meta::NamedMeta;
use pywr_schema_macros::skip_serializing_none;
use schemars::JsonSchema;

/// A stand-in for a time series that is defined elsewhere, such as in another model file that is combined with this one.
///
/// It holds no data. It keeps the model file valid while the time series is defined elsewhere,
/// and is replaced by the time series of the same name when the two networks are combined.
/// Running a model that still holds a placeholder time series is an error.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceholderTimeSeries {
    pub meta: NamedMeta,
}

impl VisitPaths for PlaceholderTimeSeries {}

#[cfg(feature = "core")]
mod core {
    use super::PlaceholderTimeSeries;
    use crate::time_series::{LoadedTimeSeries, TimeSeriesError};

    impl PlaceholderTimeSeries {
        pub fn load(&self) -> Result<LoadedTimeSeries, TimeSeriesError> {
            Err(TimeSeriesError::PlaceholderTimeSeriesNotAllowed {
                name: self.meta.name.clone(),
            })
        }
    }
}
