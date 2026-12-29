use crate::network::ResolutionMaps;
use crate::parameters::errors::{ConstCalculationError, ParameterSetupError};
use crate::parameters::{
    ActivationFunction, BuiltParameter, ConstParameter, MaybeBuiltParameter, Parameter, ParameterBuildError,
    ParameterBuilder, ParameterMeta, ParameterName, ParameterState, VariableConfig, VariableDescription,
    VariableParameter, VariableParameterError, VariableParameterValues, downcast_internal_state_mut,
    downcast_internal_state_ref, downcast_variable_config_ref, try_downcast_variable_config_ref,
};
use crate::scenario::ScenarioIndex;
use crate::state::ConstParameterValues;
use crate::timestep::Timestep;

#[derive(Debug)]
pub struct ConstantParameter {
    meta: ParameterMeta,
    value: f64,
}

// We store this internal value as an Option<f64> so that it can be updated by the variable API
type InternalValue = Option<f64>;

impl ConstantParameter {
    /// Return the current value.
    ///
    /// If the internal state is None, the value is returned directly. Otherwise, the internal value must
    /// have come from the variable API and is passed through the activation function.
    fn value(&self, internal_state: &Option<Box<dyn ParameterState>>) -> f64 {
        match downcast_internal_state_ref::<InternalValue>(internal_state) {
            Some(value) => *value,
            None => self.value,
        }
    }
}

impl Parameter for ConstantParameter {
    fn meta(&self) -> &ParameterMeta {
        &self.meta
    }

    fn setup(
        &self,
        _timesteps: &[Timestep],
        _scenario_index: &ScenarioIndex,
    ) -> Result<Option<Box<dyn ParameterState>>, ParameterSetupError> {
        let value: Option<f64> = None;
        Ok(Some(Box::new(value)))
    }
    fn as_variable(&self) -> Option<&dyn VariableParameter> {
        Some(self)
    }
}

impl ConstParameter<f64> for ConstantParameter {
    fn compute(
        &self,
        _scenario_index: &ScenarioIndex,
        _values: &ConstParameterValues,
        internal_state: &mut Option<Box<dyn ParameterState>>,
    ) -> Result<f64, ConstCalculationError> {
        Ok(self.value(internal_state))
    }

    fn as_parameter(&self) -> &dyn Parameter
    where
        Self: Sized,
    {
        self
    }
}

impl VariableParameter for ConstantParameter {
    fn meta(&self) -> &ParameterMeta {
        &self.meta
    }

    fn validate_config(&self, variable_config: &dyn VariableConfig) -> Result<(), VariableParameterError> {
        try_downcast_variable_config_ref::<ActivationFunction>(variable_config)?.validate()
    }

    fn size(&self, _variable_config: &dyn VariableConfig) -> (usize, usize) {
        (1, 0)
    }

    fn describe(&self, _variable_config: &dyn VariableConfig) -> VariableDescription {
        VariableDescription {
            f64_labels: vec!["value".to_string()],
            ..Default::default()
        }
    }

    fn set_variables(
        &self,
        values_f64: &[f64],
        values_u64: &[u64],
        variable_config: &dyn VariableConfig,
        internal_state: &mut Option<Box<dyn ParameterState>>,
    ) -> Result<(), VariableParameterError> {
        let activation_function = downcast_variable_config_ref::<ActivationFunction>(variable_config);

        if !values_u64.is_empty() {
            return Err(VariableParameterError::IncorrectNumberOfU64Values {
                expected: 0,
                received: values_u64.len(),
            });
        }

        if values_f64.len() == 1 {
            let value = downcast_internal_state_mut::<InternalValue>(internal_state);
            *value = Some(activation_function.apply(values_f64[0]));
            Ok(())
        } else {
            Err(VariableParameterError::IncorrectNumberOfValues {
                expected: 1,
                received: values_f64.len(),
            })
        }
    }

    fn get_variables(&self, internal_state: &Option<Box<dyn ParameterState>>) -> Option<VariableParameterValues> {
        downcast_internal_state_ref::<InternalValue>(internal_state)
            .as_ref()
            .map(|value| VariableParameterValues {
                f64: vec![*value],
                u64: vec![],
            })
    }

    fn get_lower_bounds(&self, variable_config: &dyn VariableConfig) -> Option<VariableParameterValues> {
        let activation_function = downcast_variable_config_ref::<ActivationFunction>(variable_config);
        Some(VariableParameterValues {
            f64: vec![activation_function.lower_bound()],
            u64: vec![],
        })
    }

    fn get_upper_bounds(&self, variable_config: &dyn VariableConfig) -> Option<VariableParameterValues> {
        let activation_function = downcast_variable_config_ref::<ActivationFunction>(variable_config);
        Some(VariableParameterValues {
            f64: vec![activation_function.upper_bound()],
            u64: vec![],
        })
    }
}

#[derive(Debug)]
pub struct ConstantParameterBuilder {
    meta: ParameterMeta,
    value: f64,
}

impl ConstantParameterBuilder {
    pub fn new(name: ParameterName, value: f64) -> Self {
        Self {
            meta: ParameterMeta::new(name),
            value,
        }
    }
}

impl ParameterBuilder<f64> for ConstantParameterBuilder {
    fn name(&self) -> &ParameterName {
        &self.meta.name
    }

    fn build(
        self: Box<Self>,
        _resolution_maps: &ResolutionMaps,
    ) -> Result<MaybeBuiltParameter<f64>, ParameterBuildError> {
        Ok(BuiltParameter::Const(Box::new(ConstantParameter {
            meta: self.meta,
            value: self.value,
        }))
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::ConstantParameter;
    use crate::parameters::{ActivationFunction, Parameter, ParameterMeta, VariableParameter};
    use crate::test_utils::default_domain;
    use float_cmp::assert_approx_eq;
    use std::f64::consts::PI;

    #[test]
    fn test_variable_api() {
        let domain = default_domain();

        let var = ActivationFunction::Unit { min: 0.0, max: 2.0 };
        let p = ConstantParameter {
            meta: ParameterMeta::new("my-parameter".into()),
            value: 1.0,
        };
        let mut state = p
            .setup(domain.time().timesteps(), domain.scenarios().indices().first().unwrap())
            .unwrap();

        // No value set initially
        assert_eq!(p.get_variables(&state), None);

        // Update the value via the variable API
        p.set_variables(&[2.0], &[], &var, &mut state).unwrap();

        // Check the parameter returns the new value
        assert_approx_eq!(f64, p.value(&state), 2.0);

        let values = p.get_variables(&state).unwrap();
        assert_approx_eq!(&[f64], &values.f64, &[2.0]);
        assert!(values.u64.is_empty());
    }

    #[test]
    /// Test `ConstantParameter` returns the correct value.
    fn test_constant_parameter() {
        let domain = default_domain();

        let p = ConstantParameter {
            meta: ParameterMeta::new("my-parameter".into()),
            value: PI,
        };
        let state = p
            .setup(domain.time().timesteps(), domain.scenarios().indices().first().unwrap())
            .unwrap();

        assert_approx_eq!(f64, p.value(&state), PI);
    }
}
