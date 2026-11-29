use crate::parameters::{ActivationFunction, MonthlyProfileVariableConfig, RbfProfileVariableConfig};
use pywr_schema_macros::skip_serializing_none;
use schemars::JsonSchema;
use strum_macros::{Display, EnumDiscriminants, EnumString, IntoStaticStr, VariantNames};

/// Configuration of a variable parameter.
///
/// The variant must be one supported by the type of the parameter it is applied to:
///
/// - [`VariableConfig::ActivationFunction`]: `Constant` and `Offset` parameters.
/// - [`VariableConfig::MonthlyProfile`]: `MonthlyProfile` parameters.
/// - [`VariableConfig::RbfProfile`]: `RbfProfile` parameters.
///
/// A mismatch is reported as an error when the config is built for a network.
#[derive(serde::Deserialize, serde::Serialize, Debug, EnumDiscriminants, Clone, JsonSchema, Display)]
#[serde(tag = "type", deny_unknown_fields)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, VariantNames))]
// This creates a separate enum called `VariableConfigType` that is available in this module.
#[strum_discriminants(name(VariableConfigType))]
pub enum VariableConfig {
    /// The variable value is transformed by an activation function before it is used.
    ///
    /// The activation function is nested in its own field because it is also tagged by `type`.
    ActivationFunction {
        activation: ActivationFunction,
    },
    RbfProfile(RbfProfileVariableConfig),
    MonthlyProfile(MonthlyProfileVariableConfig),
}

#[cfg(feature = "core")]
impl VariableConfig {
    pub(crate) fn load(&self) -> Box<dyn pywr_core::parameters::VariableConfig> {
        match self {
            VariableConfig::ActivationFunction { activation } => {
                Box::<pywr_core::parameters::ActivationFunction>::new((*activation).into())
            }
            VariableConfig::RbfProfile(rbf_profile) => {
                Box::<pywr_core::parameters::RbfProfileVariableConfig>::new((*rbf_profile).into())
            }
            VariableConfig::MonthlyProfile(monthly_profile) => {
                Box::<pywr_core::parameters::MonthlyProfileVariableConfig>::new((*monthly_profile).into())
            }
        }
    }
}

/// The variable config for a named parameter.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NamedVariableConfig {
    /// The name of the parameter to make variable.
    pub name: String,
    /// The name of the network the parameter belongs to. This is required for a multi-network
    /// model, and must not be given for a single-network model.
    pub network: Option<String>,
    /// The names of the groups of related variables this variable belongs to.
    ///
    /// Variables that share a group name are related. Groups are information for users and
    /// optimisation tools, and do not change how the variable is applied. Each name must be
    /// non-empty and may only be listed once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// A description of what the variable controls.
    pub description: Option<String>,
    pub config: VariableConfig,
}

#[cfg(feature = "core")]
impl NamedVariableConfig {
    pub(crate) fn metadata(&self) -> pywr_core::network_variable_config::VariableMetadata {
        pywr_core::network_variable_config::VariableMetadata {
            groups: self.groups.clone(),
            description: self.description.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::VariableConfig;

    #[test]
    fn test_activation_function_config() {
        let data = r#"
            {
                "type": "ActivationFunction",
                "activation": {
                    "type": "Unit",
                    "min": 0.0,
                    "max": 2.0
                }
            }"#;

        let config: VariableConfig = serde_json::from_str(data).unwrap();
        assert!(matches!(config, VariableConfig::ActivationFunction { .. }));
    }
}
