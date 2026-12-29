use crate::error::ComponentConversionError;
use crate::error::SchemaError;
use crate::metric::{Metric, NodeComponentReference};
#[cfg(feature = "core")]
use crate::network::LoadArgs;
use crate::nodes::NodeMeta;
#[cfg(feature = "core")]
use crate::nodes::attributes::field_not_set;
use crate::nodes::core::StorageInitialVolume;
#[cfg(feature = "core")]
use crate::nodes::{NodeAttribute, VirtualNode};
use crate::parameters::Parameter;
use crate::v1::{ConversionData, TryFromV1, try_convert_initial_storage, try_convert_node_attr, try_convert_node_meta};
use crate::validation::VirtualNodeProblem;
use crate::{ConversionError, node_attribute_subset_enum};
use jiff::civil::Date;
#[cfg(feature = "core")]
use log::warn;
#[cfg(feature = "core")]
use pywr_core::{
    metric::UnresolvedMetricF64,
    node::{NodeBuilderError, UnresolvedNode},
    timestep::TimeDomain,
    virtual_storage::{VirtualStorageActivePeriod, VirtualStorageNodeBuilder},
};
use pywr_schema_macros::PywrVisitAll;
use pywr_schema_macros::skip_serializing_none;
use pywr_v1_schema::nodes::{
    AnnualVirtualStorageNode as AnnualVirtualStorageNodeV1, MonthlyVirtualStorageNode as MonthlyVirtualStorageNodeV1,
    RollingVirtualStorageNode as RollingVirtualStorageNodeV1,
    SeasonalVirtualStorageNode as SeasonalVirtualStorageNodeV1, VirtualStorageNode as VirtualStorageNodeV1,
};
use schemars::JsonSchema;
use std::num::{NonZeroU8, NonZeroUsize};
use strum::IntoEnumIterator;
use strum_macros::{Display, EnumDiscriminants, EnumIter, EnumString, IntoStaticStr};

// This macro generates a subset enum for the `VirtualStorageNode` attributes.
// It allows for easy conversion between the enum and the `NodeAttribute` type.
node_attribute_subset_enum! {
    pub enum VirtualStorageNodeAttribute {
        Volume,
        ProportionalVolume,
        MaxVolume,
        MinVolume,
        Cost,
    }
}

#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct AnnualReset {
    pub day: i8,
    pub month: i8,
}

#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
/// A season that starts and ends on the same dates each year.
///
/// The end date is the first day outside the season. For example, a season for April to September
/// starts on 1 April and ends on 1 October. The season wraps around the year end if the end date is
/// earlier in the year than the start date, and is the whole year if the two dates are the same.
pub struct SeasonalReset {
    /// The day of the month on which the season starts and the volume is reset.
    pub start_day: i8,
    /// The month in which the season starts.
    pub start_month: i8,
    /// The day of the month of the first day after the season.
    pub end_day: i8,
    /// The month of the first day after the season.
    pub end_month: i8,
}

/// The reset behaviour for a virtual storage node.
///
/// If provided this determines when the virtual storage node's volume is reset.
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, JsonSchema, PywrVisitAll, Display, EnumDiscriminants)]
#[serde(tag = "type", deny_unknown_fields)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(VirtualStorageResetType))]
pub enum VirtualStorageReset {
    Never,
    /// Reset annually on a specific day and month, or in the first time-step after it if none falls
    /// on that date. A reset on 29 February happens on 1 March in other years.
    Annual(AnnualReset),
    /// Reset every N months.
    Monthly {
        months: NonZeroU8,
        /// The number of months of the first period that passed before the first time-step. This
        /// brings the first reset forward, and must not be more than `months`. If it equals
        /// `months`, the first reset is in the first time-step. The default is zero.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        initial_months: Option<u8>,
    },
    Seasonal(SeasonalReset),
}

impl VirtualStorageReset {
    /// Check that each day and month make a date, and that the first monthly period didn't end
    /// before the model starts.
    pub fn validate(&self) -> Result<(), Vec<VirtualNodeProblem>> {
        let mut problems = Vec::new();

        let mut check = |day_field, month_field, day, month| {
            // A leap year, so 29 February is a date.
            if Date::new(2016, month, day).is_err() {
                problems.push(VirtualNodeProblem::NotADate {
                    day_field,
                    month_field,
                    day,
                    month,
                });
            }
        };

        match self {
            Self::Annual(annual) => check("day", "month", annual.day, annual.month),
            Self::Seasonal(season) => {
                check("start_day", "start_month", season.start_day, season.start_month);
                check("end_day", "end_month", season.end_day, season.end_month);
            }
            Self::Monthly { months, initial_months } => {
                if let Some(initial_months) = *initial_months
                    && initial_months > months.get()
                {
                    problems.push(VirtualNodeProblem::InitialMonthsTooLarge {
                        initial_months,
                        months: months.get(),
                    });
                }
            }
            Self::Never => {}
        }

        if problems.is_empty() { Ok(()) } else { Err(problems) }
    }
}

#[cfg(feature = "core")]
impl TryInto<pywr_core::virtual_storage::VirtualStorageReset> for VirtualStorageReset {
    type Error = SchemaError;
    fn try_into(self) -> Result<pywr_core::virtual_storage::VirtualStorageReset, Self::Error> {
        let r = match self {
            VirtualStorageReset::Never => pywr_core::virtual_storage::VirtualStorageReset::Never,
            VirtualStorageReset::Annual(annual) => pywr_core::virtual_storage::VirtualStorageReset::DayOfYear {
                day: annual.day,
                month: annual.month,
            },
            VirtualStorageReset::Monthly { months, initial_months } => {
                pywr_core::virtual_storage::VirtualStorageReset::NumberOfMonths {
                    months: months.get().into(),
                    initial_months: initial_months.unwrap_or_default().into(),
                }
            }
            VirtualStorageReset::Seasonal(seasonal) => pywr_core::virtual_storage::VirtualStorageReset::DayOfYear {
                day: seasonal.start_day,
                month: seasonal.start_month,
            },
        };

        Ok(r)
    }
}

/// The length of the rolling window.
///
/// This can be specified in either days or time-steps. Volume used in a time-step is recovered
/// once it leaves the window. The volume missing at the start, or after a reset, is taken to have
/// been used evenly in the earlier time-steps that are still in the window, so with a window of
/// `n` time-steps it is recovered over the `n - 1` time-steps after the first. With a window of one
/// time-step it is recovered at once.
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, JsonSchema, PywrVisitAll, Display, EnumDiscriminants)]
#[serde(tag = "type", deny_unknown_fields)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(RollingWindowType))]
pub enum RollingWindow {
    Days { days: NonZeroUsize },
    Timesteps { timesteps: NonZeroUsize },
}

impl Default for RollingWindow {
    fn default() -> Self {
        Self::Timesteps {
            timesteps: NonZeroUsize::new(30).expect("30 is not zero"),
        }
    }
}

#[cfg(feature = "core")]
impl RollingWindow {
    /// Convert the rolling window to a number of time-steps.
    ///
    /// If the conversion fails (e.g. the number of days is less than the time-step duration) then `None` is returned.
    pub fn as_timesteps(&self, time: &TimeDomain) -> Option<NonZeroUsize> {
        match self {
            Self::Days { days } => {
                // If the timestep duration is not a whole number of days then the rolling window cannot be specified in days.
                let ts_days = time.fixed_step_duration()?.whole_days()? as usize;
                let timesteps = days.get() / ts_days;

                NonZeroUsize::new(timesteps)
            }
            Self::Timesteps { timesteps } => Some(*timesteps),
        }
    }
}

/// The volume to reset to when a reset occurs.
#[derive(
    serde::Deserialize, serde::Serialize, Copy, Clone, Debug, JsonSchema, PywrVisitAll, Display, EnumDiscriminants,
)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(VirtualStorageResetVolumeType))]
pub enum VirtualStorageResetVolume {
    Initial,
    Max,
}

#[cfg(feature = "core")]
impl From<VirtualStorageResetVolume> for pywr_core::virtual_storage::VirtualStorageResetVolume {
    fn from(val: VirtualStorageResetVolume) -> pywr_core::virtual_storage::VirtualStorageResetVolume {
        match val {
            VirtualStorageResetVolume::Initial => pywr_core::virtual_storage::VirtualStorageResetVolume::Initial,
            VirtualStorageResetVolume::Max => pywr_core::virtual_storage::VirtualStorageResetVolume::Max,
        }
    }
}

/// How a node combines its own cost with the costs of the virtual storage nodes it belongs to.
#[derive(
    serde::Deserialize,
    serde::Serialize,
    Copy,
    Clone,
    Debug,
    PartialEq,
    Eq,
    JsonSchema,
    PywrVisitAll,
    Display,
    EnumDiscriminants,
)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(VirtualStorageCostAggregationType))]
pub enum VirtualStorageCostAggregation {
    /// Add the costs together.
    Sum,
    /// Use the largest cost.
    Max,
    /// Use the smallest cost.
    Min,
}

#[cfg(feature = "core")]
impl From<pywr_core::node::CostAggFunc> for VirtualStorageCostAggregation {
    fn from(val: pywr_core::node::CostAggFunc) -> VirtualStorageCostAggregation {
        match val {
            pywr_core::node::CostAggFunc::Sum => VirtualStorageCostAggregation::Sum,
            pywr_core::node::CostAggFunc::Max => VirtualStorageCostAggregation::Max,
            pywr_core::node::CostAggFunc::Min => VirtualStorageCostAggregation::Min,
        }
    }
}

#[cfg(feature = "core")]
impl From<VirtualStorageCostAggregation> for pywr_core::node::CostAggFunc {
    fn from(val: VirtualStorageCostAggregation) -> pywr_core::node::CostAggFunc {
        match val {
            VirtualStorageCostAggregation::Sum => pywr_core::node::CostAggFunc::Sum,
            VirtualStorageCostAggregation::Max => pywr_core::node::CostAggFunc::Max,
            VirtualStorageCostAggregation::Min => pywr_core::node::CostAggFunc::Min,
        }
    }
}

/// A virtual storage node that can be used to represent non-physical storage constraints.
///
/// This is typically used to represent storage limits that are associated with licences or
/// other artificial constraints. The storage is drawdown by the nodes specified in the
/// `nodes` field. The `component` of the node reference is used to determine the flow that is
/// used by storage. The rate of drawdown is determined by the `factors` field, which
/// multiplies the flow by the factor to determine the rate of drawdown. If not specified
/// the factor is assumed to be 1.0 for each node.
///
/// The `max_volume` and `min_volume` fields are used to determine the maximum and minimum
/// volume of the storage. If `max_volume` is not specified then the storage is
/// unlimited. If `min_volume` is not specified then it is assumed to be zero.
///
/// The `reset` field can be used to specify when the storage is reset to a specific volume.
/// By default, the storage is never reset. The choices in [`VirtualStorageReset`] are:
/// - `Never`: The storage is never reset.
/// - `Annual`: The storage is reset annually on a specific day and month.
/// - `Monthly`: The storage is reset every N months. The first reset can be brought forward with
///   `initial_months`.
/// - `Seasonal`: The storage is reset at the start date and applies until the end date, which is the
///   first day outside the season.
///
/// If the `reset` field is specified, the `reset_volume` field determines the volume that each
/// reset sets. The first time-step starts from the volume in the `initial_volume` field, unless a
/// reset falls on it: an `Annual` or `Seasonal` reset on the first time-step's date, or a `Monthly`
/// reset whose `initial_months` equals `months`.
/// The choices in [`VirtualStorageResetVolume`] are:
/// - `Initial`: The storage is reset to the initial volume specified in the `initial_volume` field.
///   This is the default if `reset_volume` is not specified.
/// - `Max`: The storage is reset to the maximum volume specified in the `max_volume` field.
///
/// The `cost` field adds a cost to the nodes in `nodes`, for example to make a licence more
/// expensive to use as it runs low. It only applies when `cost_aggregation` is also given; without
/// it the cost is ignored, with a warning when the model is built. A `cost_aggregation` without a
/// `cost` is a validation problem. The `cost_aggregation` sets how each node combines its own cost with
/// the costs of the virtual storage nodes it belongs to. The choices in
/// [`VirtualStorageCostAggregation`] are:
/// - `Sum`: The costs are added together.
/// - `Max`: The largest cost is used.
/// - `Min`: The smallest cost is used.
///
/// Each virtual storage's cost is multiplied by the node's factor before it is combined, so a
/// negative factor makes the cost an incentive. A virtual storage in which the node's factor is
/// zero is left out. A node without a cost of its own combines only the virtual storage costs. A virtual storage outside
/// its active period (see `Seasonal` above) adds no cost. If nothing is left to combine, the
/// node's cost is zero.
///
/// A node has one aggregation for all of its virtual storage nodes, so every virtual storage that
/// gives a `cost_aggregation` for the same node must give the same one. Validation takes a
/// reference without a `component` to be to the node's default component. Different components
/// that reach the same `pywr-core` node, such as a `Link`'s `Inflow` and `Outflow`, are reported
/// when the model is built.
///
/// # Examples
///
/// A licence whose cost rises as it is used. The cost is interpolated from its proportional
/// volume: zero when full, 5.0 at half full and 20.0 when empty. With `Sum`, this cost is added
/// to the cost of `abstraction1`:
/// ```json
#[doc = include_str!("doc_examples/virtual_storage_cost.json")]
/// ```
///
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Clone, Default, Debug, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct VirtualStorageNode {
    pub meta: NodeMeta,
    /// Optional local parameters.
    pub parameters: Option<Vec<Parameter>>,
    pub nodes: Vec<NodeComponentReference>,
    pub factors: Option<Vec<f64>>,
    pub max_volume: Option<Metric>,
    pub min_volume: Option<Metric>,
    pub cost: Option<Metric>,
    /// How each node combines `cost` with its own cost. The cost is ignored without it.
    pub cost_aggregation: Option<VirtualStorageCostAggregation>,
    pub initial_volume: StorageInitialVolume,
    pub reset: Option<VirtualStorageReset>,
    pub reset_volume: Option<VirtualStorageResetVolume>,
    pub window: Option<RollingWindow>,
}

impl VirtualStorageNode {
    const DEFAULT_ATTRIBUTE: VirtualStorageNodeAttribute = VirtualStorageNodeAttribute::Volume;
    pub const DEFAULT_FACTOR: f64 = 1.0;
    pub const DEFAULT_RESET: VirtualStorageReset = VirtualStorageReset::Never;
    pub const DEFAULT_RESET_VOLUME: VirtualStorageResetVolume = VirtualStorageResetVolume::Initial;

    pub fn input_connectors(&self) -> Result<Vec<(&str, Option<String>)>, SchemaError> {
        Ok(vec![])
    }

    pub fn output_connectors(&self) -> Result<Vec<(&str, Option<String>)>, SchemaError> {
        Ok(vec![])
    }

    pub fn default_attribute(&self) -> VirtualStorageNodeAttribute {
        Self::DEFAULT_ATTRIBUTE
    }

    /// The attributes this node offers; `MaxVolume` requires `max_volume` to be set.
    pub fn available_attributes(&self) -> Vec<VirtualStorageNodeAttribute> {
        VirtualStorageNodeAttribute::iter()
            .filter(|attr| match attr {
                VirtualStorageNodeAttribute::MaxVolume => self.max_volume.is_some(),
                // A cost without an aggregation is ignored, so there is no cost to read.
                VirtualStorageNodeAttribute::Cost => self.cost.is_some() && self.cost_aggregation.is_some(),
                _ => true,
            })
            .collect()
    }

    pub fn validate(&self) -> Result<(), Vec<VirtualNodeProblem>> {
        let mut problems = Vec::new();

        if let Err(problem) = self
            .initial_volume
            .validate(self.min_volume.as_ref(), self.max_volume.as_ref())
        {
            problems.push(VirtualNodeProblem::InitialVolume(problem));
        }
        if let Some(Err(reset_problems)) = self.reset.as_ref().map(VirtualStorageReset::validate) {
            problems.extend(reset_problems);
        }
        if self.cost_aggregation.is_some() && self.cost.is_none() {
            problems.push(VirtualNodeProblem::CostAggregationWithoutCost);
        }

        if problems.is_empty() { Ok(()) } else { Err(problems) }
    }
}

#[cfg(feature = "core")]
impl VirtualStorageNode {
    /// The pywr-core virtual storage node this node adds.
    fn core_node(&self) -> UnresolvedNode {
        UnresolvedNode::new(&self.meta.name, "virtual_storage")
    }
    /// This returns the node indices for flow constraints based on the nodes referenced in this virtual storage node.
    ///
    /// Note that this is a private function, as it is not supported using this node itself
    /// inside a flow constraint.
    fn nodes_for_flow_constraints(&self, args: &LoadArgs) -> Result<Vec<UnresolvedNode>, SchemaError> {
        let nodes = self
            .nodes
            .iter()
            .map(|node_ref| Self::reference_core_nodes(node_ref, args))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect();
        Ok(nodes)
    }

    /// The `pywr-core` nodes that one of the node references resolves to.
    fn reference_core_nodes(
        node_ref: &NodeComponentReference,
        args: &LoadArgs,
    ) -> Result<Vec<UnresolvedNode>, SchemaError> {
        args.schema
            .get_node_by_name(&node_ref.name)
            .ok_or_else(|| SchemaError::NodeNotFound {
                name: node_ref.name.to_string(),
            })?
            .nodes_for_flow_constraints(node_ref.component)
    }

    /// Give each `pywr-core` node of this virtual storage its cost aggregation.
    fn apply_cost_aggregation(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        aggregation: VirtualStorageCostAggregation,
    ) -> Result<(), SchemaError> {
        for node_ref in &self.nodes {
            for core_node in Self::reference_core_nodes(node_ref, args)? {
                let node_builder = network
                    .node_builder(&core_node)
                    .ok_or_else(|| SchemaError::CoreNodeNotFound {
                        name: core_node.name().to_string(),
                        sub_name: core_node.sub_name().to_string(),
                    })?;

                if let Err(source) = node_builder.cost_agg_func(aggregation.into()) {
                    return Err(match source {
                        NodeBuilderError::ConflictingCostAggFunc { existing, .. } => {
                            let existing = existing.into();
                            SchemaError::ConflictingCostAggregation {
                                node: match node_ref.component {
                                    Some(component) => format!("{}[{component}]", node_ref.name),
                                    None => node_ref.name.clone(),
                                },
                                core_node: core_node.to_string(),
                                aggregation,
                                existing,
                                existing_by: self.find_cost_aggregation(args, &core_node, existing),
                            }
                        }
                        source => SchemaError::VirtualStorageCostAggregation {
                            node: core_node.to_string(),
                            source: Box::new(source),
                        },
                    });
                }
            }
        }
        Ok(())
    }

    /// The name of another virtual storage that gives `core_node` the cost `aggregation`.
    fn find_cost_aggregation(
        &self,
        args: &LoadArgs,
        core_node: &UnresolvedNode,
        aggregation: VirtualStorageCostAggregation,
    ) -> Option<String> {
        args.schema
            .virtual_nodes
            .iter()
            .flatten()
            .filter_map(|virtual_node| match virtual_node {
                VirtualNode::VirtualStorage(vs) => Some(vs),
                _ => None,
            })
            .filter(|vs| vs.meta.name != self.meta.name)
            .filter(|vs| vs.cost.is_some() && vs.cost_aggregation == Some(aggregation))
            .find(|vs| {
                vs.nodes_for_flow_constraints(args)
                    .is_ok_and(|nodes| nodes.contains(core_node))
            })
            .map(|vs| vs.meta.name.clone())
    }
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
    ) -> Result<(), SchemaError> {
        let nodes = self.nodes_for_flow_constraints(args)?;
        let factors = self
            .factors
            .clone()
            .unwrap_or_else(|| vec![Self::DEFAULT_FACTOR; nodes.len()]);

        // A seasonal virtual storage is only active within its season
        let active_period = match &self.reset {
            Some(VirtualStorageReset::Seasonal(seasonal)) => VirtualStorageActivePeriod::Period {
                start_day: seasonal.start_day,
                start_month: seasonal.start_month,
                end_day: seasonal.end_day,
                end_month: seasonal.end_month,
            },
            _ => VirtualStorageActivePeriod::Always,
        };

        let mut builder = VirtualStorageNodeBuilder::new(
            self.core_node(),
            &nodes,
            &factors,
            self.initial_volume.into(),
            self.reset.clone().unwrap_or(Self::DEFAULT_RESET).try_into()?,
            self.reset_volume.unwrap_or(Self::DEFAULT_RESET_VOLUME).into(),
            active_period,
        );

        // The cost only applies to the nodes when it has an aggregation, so the core
        // virtual storage is not given a cost without one.
        match (&self.cost, self.cost_aggregation) {
            (Some(cost), Some(cost_aggregation)) => {
                let value = cost.load(network, args, Some(&self.meta.name))?;
                builder.cost(value);
                self.apply_cost_aggregation(network, args, cost_aggregation)?;
            }
            (Some(_), None) => {
                // Not a validation problem, as models converted from pywr v1 have these.
                warn!(
                    "The virtual storage `{}` has a `cost` but no `cost_aggregation`, so its cost is ignored.",
                    self.meta.name
                );
            }
            // A `cost_aggregation` without a `cost` is a validation problem.
            (None, _) => {}
        }

        if let Some(min_volume) = &self.min_volume {
            let value = min_volume.load(network, args, Some(&self.meta.name))?;
            builder.min_volume(value);
        }

        if let Some(max_volume) = &self.max_volume {
            let value = max_volume.load(network, args, Some(&self.meta.name))?;
            builder.max_volume(value);
        }

        if let Some(window) = &self.window {
            let rolling_window =
                window
                    .as_timesteps(args.domain.time())
                    .ok_or_else(|| SchemaError::InvalidRollingWindow {
                        name: self.meta.name.clone(),
                    })?;
            builder.rolling_window(rolling_window);
        }

        network.virtual_storage_node(builder);
        Ok(())
    }

    pub fn create_metric(&self, attribute: Option<NodeAttribute>) -> Result<UnresolvedMetricF64, SchemaError> {
        // Use the default attribute if none is specified
        let attr = match attribute {
            Some(attr) => attr.try_into()?,
            None => Self::DEFAULT_ATTRIBUTE,
        };

        let name = self.core_node();

        let metric = match attr {
            VirtualStorageNodeAttribute::Volume => UnresolvedMetricF64::VirtualStorageVolume(name),
            VirtualStorageNodeAttribute::ProportionalVolume => {
                UnresolvedMetricF64::VirtualStorageProportionalVolume(name)
            }
            VirtualStorageNodeAttribute::MaxVolume => {
                if self.max_volume.is_none() {
                    return Err(field_not_set(attr, &self.meta.name, "max_volume"));
                }
                UnresolvedMetricF64::VirtualStorageMaxVolume(name)
            }
            VirtualStorageNodeAttribute::MinVolume => UnresolvedMetricF64::VirtualStorageMinVolume(name),
            VirtualStorageNodeAttribute::Cost => {
                if self.cost.is_none() {
                    return Err(field_not_set(attr, &self.meta.name, "cost"));
                }
                if self.cost_aggregation.is_none() {
                    return Err(field_not_set(attr, &self.meta.name, "cost_aggregation"));
                }
                UnresolvedMetricF64::VirtualStorageCost(name)
            }
        };

        Ok(metric)
    }
}

impl TryFromV1<VirtualStorageNodeV1> for VirtualStorageNode {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: VirtualStorageNodeV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NodeMeta = try_convert_node_meta(v1.meta)?;

        let initial_volume = try_convert_initial_storage(
            &meta.name,
            "initial_volume",
            v1.initial_volume,
            v1.initial_volume_pc,
            v1.max_volume.as_ref(),
            conversion_data,
        )?;

        let cost = try_convert_node_attr(&meta.name, "cost", v1.cost, parent_node, conversion_data)?;
        let max_volume = try_convert_node_attr(&meta.name, "max_volume", v1.max_volume, parent_node, conversion_data)?;
        let min_volume = try_convert_node_attr(&meta.name, "min_volume", v1.min_volume, parent_node, conversion_data)?;

        let nodes = v1.nodes.into_iter().map(|v| v.into()).collect();

        let n = Self {
            meta,
            parameters: None,
            nodes,
            factors: v1.factors,
            max_volume,
            min_volume,
            cost,
            // pywr v1 ignores virtual storage costs, so leave them off to keep its behaviour.
            cost_aggregation: None,
            initial_volume,
            reset: None,
            reset_volume: None,
            window: None,
        };
        Ok(n)
    }
}

impl TryFromV1<AnnualVirtualStorageNodeV1> for VirtualStorageNode {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: AnnualVirtualStorageNodeV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NodeMeta = try_convert_node_meta(v1.meta)?;

        let initial_volume = try_convert_initial_storage(
            &meta.name,
            "initial_volume",
            v1.initial_volume,
            v1.initial_volume_pc,
            v1.max_volume.as_ref(),
            conversion_data,
        )?;

        let cost = try_convert_node_attr(&meta.name, "cost", v1.cost, parent_node, conversion_data)?;
        let max_volume = try_convert_node_attr(&meta.name, "max_volume", v1.max_volume, parent_node, conversion_data)?;
        let min_volume = try_convert_node_attr(&meta.name, "min_volume", v1.min_volume, parent_node, conversion_data)?;

        let nodes = v1.nodes.into_iter().map(|n| n.into()).collect();

        let reset_volume = if v1.reset_to_initial_volume {
            Some(VirtualStorageResetVolume::Initial)
        } else {
            Some(VirtualStorageResetVolume::Max)
        };

        let n = Self {
            meta,
            parameters: None,
            nodes,
            factors: v1.factors,
            max_volume,
            min_volume,
            cost,
            // pywr v1 ignores virtual storage costs, so leave them off to keep its behaviour.
            cost_aggregation: None,
            initial_volume,
            reset: Some(VirtualStorageReset::Annual(AnnualReset {
                day: v1.reset_day as i8,
                month: v1.reset_month as i8,
            })),
            reset_volume,
            window: None,
        };
        Ok(n)
    }
}

impl TryFromV1<MonthlyVirtualStorageNodeV1> for VirtualStorageNode {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: MonthlyVirtualStorageNodeV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NodeMeta = try_convert_node_meta(v1.meta)?;

        let initial_volume = try_convert_initial_storage(
            &meta.name,
            "initial_volume",
            v1.initial_volume,
            v1.initial_volume_pc,
            v1.max_volume.as_ref(),
            conversion_data,
        )?;

        let cost = try_convert_node_attr(&meta.name, "cost", v1.cost, parent_node, conversion_data)?;
        let max_volume = try_convert_node_attr(&meta.name, "max_volume", v1.max_volume, parent_node, conversion_data)?;
        let min_volume = try_convert_node_attr(&meta.name, "min_volume", v1.min_volume, parent_node, conversion_data)?;

        let nodes = v1.nodes.into_iter().map(|n| n.into()).collect();

        let reset_volume = if v1.reset_to_initial_volume {
            Some(VirtualStorageResetVolume::Initial)
        } else {
            Some(VirtualStorageResetVolume::Max)
        };

        let Some(months) = NonZeroU8::new(v1.months) else {
            return Err(Box::new(ComponentConversionError::Node {
                name: meta.name,
                attr: "months".to_string(),
                error: ConversionError::UnsupportedFeature {
                    feature: "A reset every zero months is not supported".to_string(),
                },
            }));
        };

        let initial_months = match v1.initial_months {
            0 => None,
            // v1 resets in the first time-step if they are equal
            n if n <= v1.months => Some(n),
            // v1 never resets
            _ => {
                return Err(Box::new(ComponentConversionError::Node {
                    name: meta.name,
                    attr: "initial_months".to_string(),
                    error: ConversionError::UnsupportedFeature {
                        feature: "An `initial_months` greater than `months` is not supported".to_string(),
                    },
                }));
            }
        };

        let n = Self {
            meta,
            parameters: None,
            nodes,
            factors: v1.factors,
            max_volume,
            min_volume,
            cost,
            // pywr v1 ignores virtual storage costs, so leave them off to keep its behaviour.
            cost_aggregation: None,
            initial_volume,
            reset: Some(VirtualStorageReset::Monthly { months, initial_months }),
            reset_volume,
            window: None,
        };
        Ok(n)
    }
}

impl TryFromV1<RollingVirtualStorageNodeV1> for VirtualStorageNode {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: RollingVirtualStorageNodeV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NodeMeta = try_convert_node_meta(v1.meta)?;

        // Unlike the other virtual storage nodes, v1 starts this one empty if neither is given.
        let v1_initial_volume = match (v1.initial_volume, v1.initial_volume_pc) {
            (None, None) => Some(0.0),
            (volume, _) => volume,
        };
        let initial_volume = try_convert_initial_storage(
            &meta.name,
            "initial_volume",
            v1_initial_volume,
            v1.initial_volume_pc,
            v1.max_volume.as_ref(),
            conversion_data,
        )?;

        let cost = try_convert_node_attr(&meta.name, "cost", v1.cost, parent_node, conversion_data)?;
        let max_volume = try_convert_node_attr(&meta.name, "max_volume", v1.max_volume, parent_node, conversion_data)?;
        let min_volume = try_convert_node_attr(&meta.name, "min_volume", v1.min_volume, parent_node, conversion_data)?;

        let window = if let Some(days) = v1.days {
            if let Some(days) = NonZeroUsize::new(days as usize) {
                RollingWindow::Days { days }
            } else {
                return Err(Box::new(ComponentConversionError::Node {
                    name: meta.name.clone(),
                    attr: "window".to_string(),
                    error: ConversionError::UnsupportedFeature {
                        feature: "Rolling window with zero `days` is not supported".to_string(),
                    },
                }));
            }
        } else if let Some(timesteps) = v1.timesteps {
            if let Some(timesteps) = NonZeroUsize::new(timesteps as usize) {
                RollingWindow::Timesteps { timesteps }
            } else {
                return Err(Box::new(ComponentConversionError::Node {
                    name: meta.name.clone(),
                    attr: "window".to_string(),
                    error: ConversionError::UnsupportedFeature {
                        feature: "Rolling window with zero `timesteps` is not supported".to_string(),
                    },
                }));
            }
        } else {
            return Err(Box::new(ComponentConversionError::Node {
                name: meta.name.clone(),
                attr: "window".to_string(),
                error: ConversionError::MissingAttribute {
                    attrs: vec!["days".to_string(), "timesteps".to_string()],
                },
            }));
        };

        let nodes = v1.nodes.into_iter().map(|n| n.into()).collect();

        let n = Self {
            meta,
            parameters: None,
            nodes,
            factors: v1.factors,
            max_volume,
            min_volume,
            cost,
            // pywr v1 ignores virtual storage costs, so leave them off to keep its behaviour.
            cost_aggregation: None,
            initial_volume,
            reset: None,
            reset_volume: None,
            window: Some(window),
        };
        Ok(n)
    }
}

impl TryFromV1<SeasonalVirtualStorageNodeV1> for VirtualStorageNode {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: SeasonalVirtualStorageNodeV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NodeMeta = try_convert_node_meta(v1.meta)?;

        let initial_volume = try_convert_initial_storage(
            &meta.name,
            "initial_volume",
            v1.initial_volume,
            v1.initial_volume_pc,
            v1.max_volume.as_ref(),
            conversion_data,
        )?;

        let cost = try_convert_node_attr(&meta.name, "cost", v1.cost, parent_node, conversion_data)?;
        let max_volume = try_convert_node_attr(&meta.name, "max_volume", v1.max_volume, parent_node, conversion_data)?;
        let min_volume = try_convert_node_attr(&meta.name, "min_volume", v1.min_volume, parent_node, conversion_data)?;

        let nodes = v1.nodes.into_iter().map(|n| n.into()).collect();

        let reset_volume = if v1.reset_to_initial_volume {
            Some(VirtualStorageResetVolume::Initial)
        } else {
            Some(VirtualStorageResetVolume::Max)
        };

        let reset = VirtualStorageReset::Seasonal(SeasonalReset {
            start_day: v1.reset_day as i8,
            start_month: v1.reset_month as i8,
            end_day: v1.end_day as i8,
            end_month: v1.end_month as i8,
        });

        let n = Self {
            meta,
            parameters: None,
            nodes,
            factors: v1.factors,
            max_volume,
            min_volume,
            cost,
            // pywr v1 ignores virtual storage costs, so leave them off to keep its behaviour.
            cost_aggregation: None,
            initial_volume,
            reset: Some(reset),
            reset_volume,
            window: None,
        };
        Ok(n)
    }
}
