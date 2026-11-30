use crate::metric::{MetricConsumerPhase, MetricF64, UnresolvedMetricF64};
use crate::network::ResolutionMaps;
use crate::parameters::errors::GeneralCalculationError;
use crate::parameters::{
    BuiltParameter, GeneralBeforeParameter, GeneralParameter, GeneralParameterContext, GeneralParameterEntry,
    MaybeBuiltParameter, Parameter, ParameterBuildError, ParameterBuilder, ParameterMeta, ParameterName,
    ParameterState,
};
use crate::resolve_metric_f64;

/// The value of a metric when a time-step starts, before the network is solved.
///
/// A node attribute calculated directly from a metric that changes within a time-step, such as
/// a storage node's volume, is calculated from this instead. Anything that reads the attribute
/// after the solve then gets the value the solver used, rather than one from the updated state.
#[derive(Debug)]
pub struct BeforeMetricParameter {
    meta: ParameterMeta,
    metric: MetricF64,
}

impl Parameter for BeforeMetricParameter {
    fn meta(&self) -> &ParameterMeta {
        &self.meta
    }
}

impl GeneralParameter for BeforeMetricParameter {
    fn as_parameter(&self) -> &dyn Parameter
    where
        Self: Sized,
    {
        self
    }
}

impl GeneralBeforeParameter<f64> for BeforeMetricParameter {
    fn before(
        &self,
        ctx: GeneralParameterContext<'_>,
        _internal_state: &mut Option<Box<dyn ParameterState>>,
    ) -> Result<f64, GeneralCalculationError> {
        Ok(self.metric.get_value(ctx.network, ctx.state)?)
    }
}

/// Builder for creating a [`BeforeMetricParameter`].
#[derive(Debug)]
pub struct BeforeMetricParameterBuilder {
    meta: ParameterMeta,
    metric: UnresolvedMetricF64,
}

impl BeforeMetricParameterBuilder {
    pub fn new(name: ParameterName, metric: UnresolvedMetricF64) -> Self {
        Self {
            meta: ParameterMeta::new(name),
            metric,
        }
    }
}

impl ParameterBuilder<f64> for BeforeMetricParameterBuilder {
    fn name(&self) -> &ParameterName {
        &self.meta.name
    }

    fn build(
        self: Box<Self>,
        resolution_maps: &ResolutionMaps,
    ) -> Result<MaybeBuiltParameter<f64>, ParameterBuildError> {
        let metric = resolve_metric_f64!(
            self,
            self.metric,
            resolution_maps,
            MetricConsumerPhase::Before,
            "metric"
        );

        let p = BeforeMetricParameter {
            meta: self.meta,
            metric,
        };

        Ok(BuiltParameter::General(GeneralParameterEntry::before(p)).into())
    }
}
