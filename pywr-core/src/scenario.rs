#![warn(clippy::pedantic)]
use std::collections::{BTreeSet, HashMap};
use thiserror::Error;

/// Errors that can occur when building a [`ScenarioDomain`].
#[derive(Error, Debug)]
pub enum ScenarioDomainBuilderError {
    #[error("Scenario group name `{0}` already exists")]
    DuplicateGroupName(String),
    #[error("Cannot use both combinations and slices")]
    CombinationsAndSlices,
    #[error("No labels provided for for scenario group `{group}`.")]
    NoLabels { group: String },
    #[error("Scenario group `{group}` label not found: `{label}`")]
    LabelNotFound { group: String, label: String },
    #[error("Incorrect number of labels for scenario group `{group}` subset; found {found}, expected {expected}")]
    IncorrectNumberOfLabels {
        group: String,
        found: usize,
        expected: usize,
    },
    #[error("Invalid slice ({start}, {end}) for scenario group `{group}` with size {size}")]
    InvalidSlice {
        group: String,
        size: usize,
        start: usize,
        end: usize,
    },
}

/// A subset of a scenario group to run, either defined as a slice or as specific indices.
#[derive(Clone, Debug)]
pub enum ScenarioGroupSubset {
    /// Slice of scenarios to run
    Slice { start: usize, end: usize },
    /// Specific scenarios to run
    Indices(Vec<usize>),
}

/// A group of scenarios for a model.
///
/// The group may have an optional subset defined and/or labels for the scenarios.
///
/// The default group contains a single scenario with no labels and no subset.
#[derive(Clone, Debug)]
pub struct ScenarioGroup {
    /// Name of the scenario group
    name: String,
    /// Number of scenarios in the group
    size: usize,
    /// Optional subset of scenarios to run
    subset: Option<ScenarioGroupSubset>,
    /// Optional labels for the group
    labels: Option<Vec<String>>,
}

impl Default for ScenarioGroup {
    fn default() -> Self {
        Self {
            name: "Default".to_string(),
            size: 1,
            subset: None,
            labels: None,
        }
    }
}

impl ScenarioGroup {
    /// Return the name of the scenario group.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Return the number of scenarios in the group.
    #[must_use]
    pub fn size(&self) -> usize {
        self.size
    }

    /// Return the position of a label in the labels for the group.
    ///
    /// # Errors
    ///
    /// - [`ScenarioDomainBuilderError::NoLabels`] if no labels are defined for the group
    /// - [`ScenarioDomainBuilderError::LabelNotFound`] if the label is not found in the labels for the group
    fn label_position(&self, label: &str) -> Result<usize, ScenarioDomainBuilderError> {
        match &self.labels {
            Some(labels) => {
                labels
                    .iter()
                    .position(|l| l == label)
                    .ok_or_else(|| ScenarioDomainBuilderError::LabelNotFound {
                        group: self.name.clone(),
                        label: label.to_string(),
                    })
            }
            None => Err(ScenarioDomainBuilderError::NoLabels {
                group: self.name.clone(),
            }),
        }
    }
}

/// A builder for defining a subset of scenarios to run for a scenario group.
#[derive(Clone, Debug)]
enum ScenarioGroupSubsetBuilder {
    Slice { start: usize, end: usize },
    Indices(Vec<usize>),
    Labels(Vec<String>),
}

/// Builder for [`ScenarioGroup`] instances.
///
/// This allows for defining the subset of scenarios to run for a group in different ways
/// (e.g. as a slice, as specific indices, or as labels). It also allows for defining labels for the
/// group, which can be used in the subset definition.
#[derive(Clone, Debug)]
pub struct ScenarioGroupBuilder {
    name: String,
    size: usize,
    subset: Option<ScenarioGroupSubsetBuilder>,
    labels: Option<Vec<String>>,
}

impl ScenarioGroupBuilder {
    /// Create a new builder for a scenario group with the given name and size.
    ///
    /// The name must be unique within the domain, and the size must be greater than 0.
    #[must_use]
    pub fn new(name: &str, size: usize) -> Self {
        Self {
            name: name.to_string(),
            size,
            subset: None,
            labels: None,
        }
    }

    /// Set the subset of scenarios to run as a slice
    pub fn with_subset_slice(&mut self, start: usize, end: usize) -> &mut Self {
        self.subset = Some(ScenarioGroupSubsetBuilder::Slice { start, end });
        self
    }

    /// Set the subset of scenarios to run as a list of indices
    pub fn with_subset_indices(&mut self, indices: Vec<usize>) -> &mut Self {
        self.subset = Some(ScenarioGroupSubsetBuilder::Indices(indices));
        self
    }

    /// Set the subset of scenarios to run as a list of labels. The complete list of labels must
    /// be defined using the [`with_labels`](Self::with_labels) method.
    pub fn with_subset_labels<T: AsRef<str>>(&mut self, labels: &[T]) -> &mut Self {
        self.subset = Some(ScenarioGroupSubsetBuilder::Labels(
            labels.iter().map(|l| l.as_ref().to_string()).collect(),
        ));
        self
    }

    /// Set the labels for the group
    pub fn with_labels<T: AsRef<str>>(&mut self, labels: &[T]) -> &mut Self {
        self.labels = Some(labels.iter().map(|l| l.as_ref().to_string()).collect());
        self
    }

    /// Build the [`ScenarioGroup`] instance, validating the subset and labels if necessary.
    ///
    /// This will check that the slice is valid, that the labels exist if using label subsets, and that the number of labels matches the group size if labels are provided.
    ///
    /// # Errors
    ///
    /// - [`ScenarioDomainBuilderError::InvalidSlice`] if the slice is invalid (e.g. start >= end or end > size)
    /// - [`ScenarioDomainBuilderError::NoLabels`] if a label subset is defined but no labels are provided
    /// - [`ScenarioDomainBuilderError::LabelNotFound`] if a label in the subset is not found in the labels for the group
    /// - [`ScenarioDomainBuilderError::IncorrectNumberOfLabels`] if the number of labels provided does not match the group size
    pub fn build(self) -> Result<ScenarioGroup, ScenarioDomainBuilderError> {
        let subset = match self.subset {
            Some(ScenarioGroupSubsetBuilder::Slice { start, end }) => {
                if start >= end || end > self.size {
                    return Err(ScenarioDomainBuilderError::InvalidSlice {
                        group: self.name.clone(),
                        size: self.size,
                        start,
                        end,
                    });
                }

                Some(ScenarioGroupSubset::Slice { start, end })
            }
            Some(ScenarioGroupSubsetBuilder::Indices(indices)) => Some(ScenarioGroupSubset::Indices(indices)),
            Some(ScenarioGroupSubsetBuilder::Labels(subset_labels)) => {
                if let Some(labels) = &self.labels {
                    let indices: Vec<usize> = subset_labels
                        .iter()
                        .map(|l| {
                            labels.iter().position(|label| label == l).ok_or_else(|| {
                                ScenarioDomainBuilderError::LabelNotFound {
                                    label: l.clone(),
                                    group: self.name.clone(),
                                }
                            })
                        })
                        .collect::<Result<Vec<usize>, ScenarioDomainBuilderError>>()?;

                    Some(ScenarioGroupSubset::Indices(indices))
                } else {
                    return Err(ScenarioDomainBuilderError::NoLabels {
                        group: self.name.clone(),
                    });
                }
            }
            None => None,
        };

        if let Some(labels) = &self.labels
            && labels.len() != self.size
        {
            return Err(ScenarioDomainBuilderError::IncorrectNumberOfLabels {
                group: self.name,
                found: labels.len(),
                expected: self.size,
            });
        }

        Ok(ScenarioGroup {
            name: self.name,
            size: self.size,
            subset,
            labels: self.labels,
        })
    }
}

#[derive(Clone, Debug)]
pub enum ScenarioLabelOrIndex {
    Label(String),
    Index(usize),
}

impl From<String> for ScenarioLabelOrIndex {
    fn from(label: String) -> Self {
        Self::Label(label)
    }
}

impl From<&str> for ScenarioLabelOrIndex {
    fn from(label: &str) -> Self {
        Self::Label(label.to_string())
    }
}

impl From<usize> for ScenarioLabelOrIndex {
    fn from(index: usize) -> Self {
        Self::Index(index)
    }
}

/// A builder for creating a [`ScenarioDomain`].
#[derive(Clone, Debug, Default)]
pub struct ScenarioDomainBuilder {
    groups: Vec<ScenarioGroupBuilder>,
    combinations: Option<Vec<Vec<ScenarioLabelOrIndex>>>,
}

impl ScenarioDomainBuilder {
    #[must_use]
    pub fn group_map(&self) -> HashMap<String, usize> {
        self.groups
            .iter()
            .enumerate()
            .map(|(i, g)| (g.name.clone(), i))
            .collect()
    }

    /// Add a [`ScenarioGroupBuilder`] to the builder.
    ///
    /// It will be built when the [`ScenarioDomain`] is built. The order of the groups will
    /// determine the order of the scenarios in the domain.
    pub fn with_group(&mut self, group: ScenarioGroupBuilder) -> &mut Self {
        self.groups.push(group);

        self
    }

    /// Set specific combinations of scenarios to run.
    ///
    /// Each inner vector represents a combination of scenarios to run, with one entry for each group.
    /// The entries can be either the label or the index of the scenario in the group.
    pub fn with_combinations<T: Into<ScenarioLabelOrIndex>>(&mut self, combinations: Vec<Vec<T>>) -> &mut Self {
        self.combinations = Some(
            combinations
                .into_iter()
                .map(|inner| inner.into_iter().map(Into::into).collect())
                .collect(),
        );
        self
    }

    /// Build the [`ScenarioDomain`] from the defined groups and combinations.
    ///
    /// # Errors
    ///
    /// A [`ScenarioDomainBuilderError::CombinationsAndSlices`] will be returned if the combinations and slices
    /// are both defined as this is not currently supported.
    /// Other [`ScenarioDomainBuilderError`] variants may be returned from the group builders if the groups are
    /// not valid (e.g. invalid slices or labels).
    ///
    /// # Panics
    ///
    /// This will panic if the combinations are defined and contain labels that are not found in the
    /// corresponding group labels, or if the number of labels does not match the group size.
    /// However, these cases should be caught by the group builders when building the groups.
    #[allow(clippy::too_many_lines)]
    pub fn build(self) -> Result<ScenarioDomain, ScenarioDomainBuilderError> {
        let (indices, groups, scenario_map) = if self.groups.is_empty() {
            // Default to a single scenario if no groups are defined.
            (
                vec![ScenarioIndex::default()],
                vec![ScenarioGroup::default()],
                vec![None],
            )
        } else {
            // First check the group names are unique
            let mut group_names = Vec::new();
            for group_builder in &self.groups {
                if group_names.contains(&group_builder.name) {
                    return Err(ScenarioDomainBuilderError::DuplicateGroupName(
                        group_builder.name.clone(),
                    ));
                }
                group_names.push(group_builder.name.clone());
            }

            // First build the groups and validate them
            let groups: Vec<ScenarioGroup> = self
                .groups
                .into_iter()
                .map(ScenarioGroupBuilder::build)
                .collect::<Result<Vec<ScenarioGroup>, ScenarioDomainBuilderError>>()?;

            let num: usize = groups.iter().map(|grp| grp.size).product();
            let mut scenario_indices: Vec<ScenarioIndex> = Vec::with_capacity(num);

            if groups.iter().any(|grp| grp.subset.is_some()) && self.combinations.is_some() {
                return Err(ScenarioDomainBuilderError::CombinationsAndSlices);
            }

            // Handle the case where there are specific combinations of scenarios
            let scenario_map = if let Some(combinations) = &self.combinations {
                // First turn all the maybe labels into indices
                let combinations = combinations
                    .iter()
                    .map(|combination| {
                        combination
                            .iter()
                            .zip(&groups)
                            .map(|(c, group)| match c {
                                ScenarioLabelOrIndex::Label(label) => group.label_position(label),
                                ScenarioLabelOrIndex::Index(index) => Ok(*index),
                            })
                            .collect::<Result<Vec<usize>, ScenarioDomainBuilderError>>()
                    })
                    .collect::<Result<Vec<Vec<usize>>, ScenarioDomainBuilderError>>()?;

                let scenario_map_from_combinations = build_scenario_map_from_combinations(&groups, &combinations);

                for combination in combinations {
                    let simulation_indices = scenario_map_from_combinations
                        .iter()
                        .zip(combination.iter())
                        .map(|(s, c)| match s {
                            Some(set) => set.iter().position(|i| i == c).unwrap(),
                            None => *c,
                        })
                        .collect();

                    let labels: Vec<_> = groups
                        .iter()
                        .zip(combination.iter())
                        .map(|(group, idx)| match group.labels.as_ref() {
                            Some(labels) => labels[*idx].clone(),
                            None => idx.to_string(),
                        })
                        .collect();

                    let mut scenario_index_builder =
                        ScenarioIndexBuilder::new(scenario_indices.len(), simulation_indices, labels);

                    scenario_index_builder =
                        scenario_index_builder.with_schema(schema_id(&groups, &combination), combination.clone());

                    scenario_indices.push(scenario_index_builder.build());
                }
                scenario_map_from_combinations
            } else {
                // Case with either all scenarios or a subset of scenarios via slices
                let scenario_map_from_slices = build_scenario_map_from_subsets(&groups);

                let is_sliced = scenario_map_from_slices.iter().any(Option::is_some);

                if is_sliced && self.combinations.is_some() {
                    return Err(ScenarioDomainBuilderError::CombinationsAndSlices);
                }

                for scenario_id in 0..num {
                    let mut remaining = scenario_id;
                    // These are the indices as defined in the schema (i.e. all combinations)
                    let mut schema_indices: Vec<usize> = Vec::with_capacity(groups.len());
                    let mut schema_labels: Vec<String> = Vec::with_capacity(groups.len());

                    for grp in groups.iter().rev() {
                        let idx = remaining % grp.size;
                        remaining /= grp.size;
                        schema_indices.push(idx);

                        let label = match grp.labels.as_ref() {
                            Some(labels) => labels[idx].clone(),
                            None => idx.to_string(),
                        };
                        schema_labels.push(label);
                    }
                    schema_indices.reverse();
                    schema_labels.reverse();

                    // Test whether the indices are within any defined slices for each group
                    let mut include_scenario = true;

                    // These are the indices as defined for the simulation; adjusted for slices
                    let mut simulation_indices: Vec<usize> = Vec::with_capacity(groups.len());

                    for (group_index, group) in groups.iter().enumerate() {
                        if let Some(subset) = &group.subset {
                            match subset {
                                ScenarioGroupSubset::Slice { start, end } => {
                                    if schema_indices[group_index] < *start || schema_indices[group_index] >= *end {
                                        // Skip this scenario
                                        include_scenario = false;
                                        break;
                                    }
                                    simulation_indices.push(schema_indices[group_index] - start);
                                }
                                ScenarioGroupSubset::Indices(indices) => {
                                    if !indices.contains(&schema_indices[group_index]) {
                                        // Skip this scenario
                                        include_scenario = false;
                                        break;
                                    }
                                    simulation_indices
                                        .push(indices.iter().position(|i| i == &schema_indices[group_index]).unwrap());
                                }
                            }
                        } else {
                            simulation_indices.push(schema_indices[group_index]);
                        }
                    }

                    if include_scenario {
                        let simulation_id = scenario_indices.len();
                        let mut scenario_index_builder =
                            ScenarioIndexBuilder::new(simulation_id, simulation_indices, schema_labels);

                        if is_sliced {
                            scenario_index_builder = scenario_index_builder.with_schema(scenario_id, schema_indices);
                        }

                        scenario_indices.push(scenario_index_builder.build());
                    }
                }
                scenario_map_from_slices
            };

            (scenario_indices, groups, scenario_map)
        };

        Ok(ScenarioDomain {
            indices,
            groups,
            scenario_map,
        })
    }
}

fn schema_id(groups: &[ScenarioGroup], combination: &[usize]) -> usize {
    let mut id = 0;
    let mut multiplier = 1;
    for (group_index, group) in groups.iter().enumerate() {
        id += combination[group_index] * multiplier;
        multiplier *= group.size;
    }
    id
}

/// Build a map of simulation indices to schema indices for each group
fn build_scenario_map_from_subsets(groups: &[ScenarioGroup]) -> Vec<Option<Vec<usize>>> {
    let mut scenario_map: Vec<Option<Vec<usize>>> = vec![None; groups.len()];

    for (group_index, group) in groups.iter().enumerate() {
        if let Some(subset) = &group.subset {
            match subset {
                ScenarioGroupSubset::Slice { start, end } => {
                    let mut indices: Vec<usize> = Vec::with_capacity(end - start);
                    for i in *start..*end {
                        indices.push(i);
                    }
                    scenario_map[group_index] = Some(indices);
                }
                ScenarioGroupSubset::Indices(indices) => {
                    scenario_map[group_index] = Some(indices.clone());
                }
            }
        }
    }

    scenario_map
}

/// Build a map of simulation indices to schema indices for each group from a list of combinations
fn build_scenario_map_from_combinations(
    groups: &[ScenarioGroup],
    combinations: &[Vec<usize>],
) -> Vec<Option<Vec<usize>>> {
    let mut scenario_map: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); groups.len()];

    for combination in combinations {
        for (group_index, _group) in groups.iter().enumerate() {
            scenario_map[group_index].insert(combination[group_index]);
        }
    }

    let scenario_map: Vec<Option<Vec<usize>>> = scenario_map
        .iter()
        .map(|set| {
            if set.is_empty() {
                None
            } else {
                Some(set.iter().copied().collect())
            }
        })
        .collect();

    scenario_map
}

/// A scenario index and its indices for each group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioIndices {
    /// The global index of the scenario.
    pub index: usize,
    /// The index of the scenario in each group.
    pub indices: Vec<usize>,
}

impl ScenarioIndices {
    #[must_use]
    pub fn new(index: usize, indices: Vec<usize>) -> Self {
        Self { index, indices }
    }
}

impl Default for ScenarioIndices {
    fn default() -> Self {
        Self {
            index: 0,
            indices: vec![0],
        }
    }
}

pub struct ScenarioIndexBuilder {
    core: ScenarioIndices,
    schema: Option<ScenarioIndices>,
    labels: Vec<String>,
}

impl ScenarioIndexBuilder {
    pub fn new<IL, L>(index: usize, indices: Vec<usize>, labels: IL) -> Self
    where
        IL: IntoIterator<Item = L>,
        L: Into<String>,
    {
        Self {
            core: ScenarioIndices::new(index, indices),
            schema: None,
            labels: labels.into_iter().map(Into::into).collect(),
        }
    }

    #[must_use]
    pub fn with_schema(mut self, index: usize, indices: Vec<usize>) -> Self {
        self.schema = Some(ScenarioIndices::new(index, indices));
        self
    }

    #[must_use]
    pub fn build(self) -> ScenarioIndex {
        ScenarioIndex {
            core: self.core,
            schema: self.schema,
            labels: self.labels,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioIndex {
    /// The indices of the scenarios run in the model.
    core: ScenarioIndices,
    /// The indices as defined in the original schema. When running a sub-set of the
    /// schema's scenarios this will contain the original indices. Otherwise, it will
    /// be `None`.
    schema: Option<ScenarioIndices>,
    /// Labels to use for the scenario; one for each group
    labels: Vec<String>,
}

impl Default for ScenarioIndex {
    fn default() -> Self {
        Self {
            core: ScenarioIndices::default(),
            schema: None,
            labels: vec!["0".to_string()],
        }
    }
}

impl ScenarioIndex {
    /// The global index of the scenario for this simulation. This may be different
    /// from the global index of the scenario in the schema.
    #[must_use]
    pub fn simulation_id(&self) -> usize {
        self.core.index
    }

    #[must_use]
    pub fn simulation_indices(&self) -> &[usize] {
        &self.core.indices
    }

    #[must_use]
    pub fn simulation_index_for_group(&self, group_index: usize) -> usize {
        self.core.indices[group_index]
    }

    #[must_use]
    pub fn labels(&self) -> &[String] {
        &self.labels
    }

    /// The index of the scenario in each group, as defined in the original schema. This
    /// differs from [`Self::simulation_indices`] when a subset of the schema's scenarios is run.
    #[must_use]
    pub fn schema_indices(&self) -> &[usize] {
        self.schema.as_ref().map_or(&self.core.indices, |s| &s.indices)
    }

    #[must_use]
    pub fn schema_index_for_group(&self, group_index: usize) -> usize {
        self.schema
            .as_ref()
            .map_or_else(|| self.core.indices[group_index], |s| s.indices[group_index])
    }

    /// Concatenated labels for the scenario
    ///
    /// This is useful for generating a unique label for each scenario index. The labels are
    /// concatenated with a `-` separator.
    #[must_use]
    pub fn label(&self) -> String {
        self.labels.join("-")
    }
}

/// Errors that can occur from [`ScenarioDomain`].
#[derive(Error, Debug)]
#[error("Scenario group name `{name}` not found")]
pub struct ScenarioGroupNotFound {
    pub name: String,
}

/// The scenario domain for a model.
#[derive(Debug, Clone)]
pub struct ScenarioDomain {
    indices: Vec<ScenarioIndex>,
    groups: Vec<ScenarioGroup>,
    scenario_map: Vec<Option<Vec<usize>>>,
}

impl ScenarioDomain {
    /// The total number of scenario combinations in the domain.
    #[must_use]
    pub fn len(&self) -> usize {
        self.indices.len()
    }

    /// Whether the domain contains any indices.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// Return the scenario indices for the domain.
    #[must_use]
    pub fn indices(&self) -> &[ScenarioIndex] {
        &self.indices
    }

    /// Return the index of a scenario group by name
    ///
    /// # Errors
    ///
    /// - [`ScenarioGroupNotFound`] if the group name is not found in the domain.
    pub fn group_index(&self, name: &str) -> Result<usize, ScenarioGroupNotFound> {
        self.groups
            .iter()
            .position(|g| g.name == name)
            .ok_or_else(|| ScenarioGroupNotFound { name: name.to_string() })
    }

    /// Return the scenario groups for the domain.
    #[must_use]
    pub fn groups(&self) -> &[ScenarioGroup] {
        &self.groups
    }

    /// Return a map of the simulation indices to the schema indices for a group
    ///
    /// # Errors
    ///
    /// - [`ScenarioGroupNotFound`] if the group name is not found
    pub fn group_scenario_subset(&self, name: &str) -> Result<Option<&[usize]>, ScenarioGroupNotFound> {
        let group_index = self.group_index(name)?;
        Ok(self.scenario_map[group_index].as_deref())
    }

    /// Return the size of a scenario group by name
    ///
    /// # Errors
    ///
    /// - [`ScenarioGroupNotFound`] if the group name is not found
    pub fn group_size(&self, name: &str) -> Result<usize, ScenarioGroupNotFound> {
        let group_index = self.group_index(name)?;
        Ok(self.groups[group_index].size())
    }

    /// Select the scenarios of the domain that `filter` keeps.
    ///
    /// A scenario is kept if, in every group the filter names, its index in the group as defined
    /// in the schema is one the filter selects. Groups the filter does not name keep all their
    /// scenarios. Scenarios the filter selects but the domain does not simulate are recorded in
    /// the result (see [`ScenarioSelection::unsimulated`]) rather than being an error.
    ///
    /// # Errors
    ///
    /// - [`ScenarioSelectionError::GroupNotFound`] if the filter names a group not in the domain
    /// - [`ScenarioSelectionError::DuplicateGroup`] if the filter names a group more than once
    /// - [`ScenarioSelectionError::InvalidSlice`], [`ScenarioSelectionError::IndexOutOfRange`],
    ///   [`ScenarioSelectionError::NoLabels`] or [`ScenarioSelectionError::LabelNotFound`] if a
    ///   group's selection does not fit the group
    /// - [`ScenarioSelectionError::NoScenarios`] if the filter keeps none of the simulated scenarios
    pub fn select(&self, filter: &ScenarioFilter) -> Result<ScenarioSelection, ScenarioSelectionError> {
        // The schema indices each named group keeps, by the group's index in the domain.
        let mut kept: Vec<(usize, BTreeSet<usize>)> = Vec::with_capacity(filter.groups.len());
        for (name, selection) in &filter.groups {
            let group_index = self.group_index(name)?;
            if kept.iter().any(|(index, _)| *index == group_index) {
                return Err(ScenarioSelectionError::DuplicateGroup { group: name.clone() });
            }
            kept.push((group_index, selection.indices(&self.groups[group_index])?));
        }

        let positions: Vec<usize> = self
            .indices
            .iter()
            .enumerate()
            .filter(|(_, scenario_index)| {
                kept.iter()
                    .all(|(group, indices)| indices.contains(&scenario_index.schema_index_for_group(*group)))
            })
            .map(|(position, _)| position)
            .collect();

        if positions.is_empty() {
            return Err(ScenarioSelectionError::NoScenarios);
        }

        let unsimulated = kept
            .into_iter()
            .filter_map(|(group, indices)| {
                let missing: Vec<usize> = indices
                    .into_iter()
                    .filter(|i| !self.indices.iter().any(|s| s.schema_index_for_group(group) == *i))
                    .collect();
                (!missing.is_empty()).then(|| (self.groups[group].name.clone(), missing))
            })
            .collect();

        Ok(ScenarioSelection { positions, unsimulated })
    }
}

/// The scenarios of one scenario group chosen by a [`ScenarioFilter`]: a slice, specific
/// indices or specific labels of the group, as defined in the schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScenarioGroupSelection {
    /// The scenarios from `start` up to, but not including, `end`.
    Slice { start: usize, end: usize },
    /// The scenarios at these indices.
    Indices(Vec<usize>),
    /// The scenarios with these labels.
    Labels(Vec<String>),
}

impl ScenarioGroupSelection {
    /// The indices of `group` this selection chooses.
    fn indices(&self, group: &ScenarioGroup) -> Result<BTreeSet<usize>, ScenarioSelectionError> {
        match self {
            Self::Slice { start, end } => {
                if start >= end || *end > group.size {
                    return Err(ScenarioSelectionError::InvalidSlice {
                        group: group.name.clone(),
                        size: group.size,
                        start: *start,
                        end: *end,
                    });
                }
                Ok((*start..*end).collect())
            }
            Self::Indices(indices) => indices
                .iter()
                .map(|&index| {
                    if index < group.size {
                        Ok(index)
                    } else {
                        Err(ScenarioSelectionError::IndexOutOfRange {
                            group: group.name.clone(),
                            size: group.size,
                            index,
                        })
                    }
                })
                .collect(),
            Self::Labels(labels) => labels
                .iter()
                .map(|label| {
                    group.label_position(label).map_err(|error| match error {
                        ScenarioDomainBuilderError::LabelNotFound { group, label } => {
                            ScenarioSelectionError::LabelNotFound { group, label }
                        }
                        _ => ScenarioSelectionError::NoLabels {
                            group: group.name.clone(),
                        },
                    })
                })
                .collect(),
        }
    }
}

/// A filter choosing scenarios of a [`ScenarioDomain`] by their index in some of its groups;
/// see [`ScenarioDomain::select`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScenarioFilter {
    groups: Vec<(String, ScenarioGroupSelection)>,
}

impl ScenarioFilter {
    /// A filter keeping every scenario.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Keep only the scenarios of the group `name` that `selection` chooses.
    #[must_use]
    pub fn group(mut self, name: &str, selection: ScenarioGroupSelection) -> Self {
        self.groups.push((name.to_string(), selection));
        self
    }

    /// Whether the filter names no groups, and so keeps every scenario.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

/// The scenarios of a [`ScenarioDomain`] kept by a [`ScenarioFilter`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScenarioSelection {
    positions: Vec<usize>,
    unsimulated: Vec<(String, Vec<usize>)>,
}

impl ScenarioSelection {
    /// The positions in [`ScenarioDomain::indices`] of the kept scenarios, in increasing order.
    #[must_use]
    pub fn positions(&self) -> &[usize] {
        &self.positions
    }

    /// The indices the filter selects, by group, that no simulated scenario has; for example
    /// because a subset of the group is run.
    #[must_use]
    pub fn unsimulated(&self) -> &[(String, Vec<usize>)] {
        &self.unsimulated
    }

    #[must_use]
    pub fn into_positions(self) -> Vec<usize> {
        self.positions
    }
}

/// Errors from [`ScenarioDomain::select`].
#[derive(Error, Debug, PartialEq, Eq)]
pub enum ScenarioSelectionError {
    #[error("Scenario group `{name}` not found")]
    GroupNotFound { name: String },
    #[error("Scenario group `{group}` is filtered more than once")]
    DuplicateGroup { group: String },
    #[error("Invalid slice ({start}, {end}) for scenario group `{group}` with size {size}")]
    InvalidSlice {
        group: String,
        size: usize,
        start: usize,
        end: usize,
    },
    #[error("Index {index} is out of range for scenario group `{group}` with size {size}")]
    IndexOutOfRange { group: String, size: usize, index: usize },
    #[error("No labels provided for scenario group `{group}`.")]
    NoLabels { group: String },
    #[error("Scenario group `{group}` label not found: `{label}`")]
    LabelNotFound { group: String, label: String },
    #[error("The filter keeps none of the simulated scenarios")]
    NoScenarios,
}

impl From<ScenarioGroupNotFound> for ScenarioSelectionError {
    fn from(error: ScenarioGroupNotFound) -> Self {
        Self::GroupNotFound { name: error.name }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ScenarioDomain, ScenarioDomainBuilder, ScenarioDomainBuilderError, ScenarioFilter, ScenarioGroupBuilder,
        ScenarioGroupSelection, ScenarioSelectionError,
    };

    #[test]
    fn test_group_builder() {
        let mut group_builder = ScenarioGroupBuilder::new("A", 3);
        group_builder.with_subset_slice(0, 2).with_labels(&["1", "2", "3"]);

        let group = group_builder.build().unwrap();

        assert_eq!(group.name(), "A");
        assert_eq!(group.size(), 3);
    }

    #[test]
    fn test_group_builder_wrong_num_labels() {
        let mut group_builder = ScenarioGroupBuilder::new("A", 3);
        group_builder.with_labels(&["1", "2", "3", "4"]);
        let group = group_builder.build();

        assert!(group.is_err());
        assert!(matches!(
            group.err().unwrap(),
            ScenarioDomainBuilderError::IncorrectNumberOfLabels {
                group: _,
                found: 4,
                expected: 3
            }
        ));
    }

    #[test]
    fn test_group_builder_subset_labels_no_labels() {
        let mut group_builder = ScenarioGroupBuilder::new("A", 3);
        group_builder.with_subset_labels(&["1", "2", "3"]);
        let group = group_builder.build();

        assert!(group.is_err());
        assert!(matches!(
            group.err().unwrap(),
            ScenarioDomainBuilderError::NoLabels { group: _ }
        ));
    }

    #[test]
    fn test_group_builder_invalid_slice() {
        let mut group_builder = ScenarioGroupBuilder::new("A", 3);
        group_builder.with_subset_slice(0, 4);

        let group = group_builder.build();

        assert!(group.is_err());
        assert!(matches!(
            group.err().unwrap(),
            ScenarioDomainBuilderError::InvalidSlice {
                group: _,
                size: 3,
                start: 0,
                end: 4
            }
        ));
    }

    #[test]
    /// Test duplicate scenario group names
    fn test_duplicate_scenario_group_names() {
        let group_a = ScenarioGroupBuilder::new("A", 1);
        let group_b = ScenarioGroupBuilder::new("A", 1);

        let mut builder = ScenarioDomainBuilder::default();
        builder.with_group(group_a).with_group(group_b);

        let result = builder.build();

        assert!(result.is_err());
        assert!(matches!(
            result.err().unwrap(),
            ScenarioDomainBuilderError::DuplicateGroupName(_)
        ));
    }

    #[test]
    /// Test slices and combinations is invalid
    fn test_slices_and_combinations() {
        let mut group_a_builder = ScenarioGroupBuilder::new("A", 1);
        group_a_builder.with_subset_slice(0, 1);

        let mut builder = ScenarioDomainBuilder::default();
        builder
            .with_group(group_a_builder)
            .with_group(ScenarioGroupBuilder::new("B", 1))
            .with_group(ScenarioGroupBuilder::new("C", 1))
            .with_combinations(vec![vec![0, 0, 0]]);
        let result = builder.build();

        assert!(result.is_err());
        assert!(matches!(
            result.err().unwrap(),
            ScenarioDomainBuilderError::CombinationsAndSlices
        ));
    }

    #[test]
    /// Test [`ScenarioDomain`] iteration
    fn test_scenario_iteration() {
        let mut builder = ScenarioDomainBuilder::default();
        builder
            .with_group(ScenarioGroupBuilder::new("A", 10))
            .with_group(ScenarioGroupBuilder::new("B", 2))
            .with_group(ScenarioGroupBuilder::new("C", 5));

        let domain: ScenarioDomain = builder.build().unwrap();
        let mut iter = domain.indices().iter();

        // Test generation of scenario indices
        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 0);
        assert_eq!(si.simulation_indices(), &[0, 0, 0]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 1);
        assert_eq!(si.simulation_indices(), &[0, 0, 1]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 2);
        assert_eq!(si.simulation_indices(), &[0, 0, 2]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 3);
        assert_eq!(si.simulation_indices(), &[0, 0, 3]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 4);
        assert_eq!(si.simulation_indices(), &[0, 0, 4]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 5);
        assert_eq!(si.simulation_indices(), &[0, 1, 0]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 6);
        assert_eq!(si.simulation_indices(), &[0, 1, 1]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 7);
        assert_eq!(si.simulation_indices(), &[0, 1, 2]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 8);
        assert_eq!(si.simulation_indices(), &[0, 1, 3]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 9);
        assert_eq!(si.simulation_indices(), &[0, 1, 4]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 10);
        assert_eq!(si.simulation_indices(), &[1, 0, 0]);

        // Test final index
        let si = iter.last().unwrap();
        assert_eq!(si.simulation_id(), 99);
        assert_eq!(si.simulation_indices(), &[9, 1, 4]);
    }

    #[test]
    /// Test [`ScenarioDomain`] iteration with slices
    fn test_scenario_iteration_with_slices() {
        let mut group_builder = ScenarioGroupBuilder::new("A", 10);
        group_builder.with_subset_slice(2, 8);

        let mut builder = ScenarioDomainBuilder::default();
        builder.with_group(group_builder);

        let domain: ScenarioDomain = builder.build().unwrap();
        let mut iter = domain.indices().iter();

        // Test generation of scenario indices
        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 0);
        assert_eq!(si.simulation_indices(), &[0]);
        assert_eq!(si.labels(), &["2"]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 1);
        assert_eq!(si.simulation_indices(), &[1]);
        assert_eq!(si.labels(), &["3"]);

        // Test final index
        let si = iter.last().unwrap();
        assert_eq!(si.simulation_id(), 5);
        assert_eq!(si.simulation_indices(), &[5]);
        assert_eq!(si.labels(), &["7"]);
    }

    #[test]
    /// Test [`ScenarioDomain`] iteration with combinations
    fn test_scenario_iteration_with_combinations() {
        let mut builder = ScenarioDomainBuilder::default();
        builder
            .with_group(ScenarioGroupBuilder::new("A", 10))
            .with_group(ScenarioGroupBuilder::new("B", 2))
            .with_group(ScenarioGroupBuilder::new("C", 5))
            .with_combinations(vec![vec![0, 0, 0], vec![0, 1, 0], vec![0, 1, 1], vec![2, 1, 3]]);
        let domain = builder.build().unwrap();

        let mut iter = domain.indices().iter();

        // Test generation of scenario indices
        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 0);
        assert_eq!(si.simulation_indices(), &[0, 0, 0]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 1);
        assert_eq!(si.simulation_indices(), &[0, 1, 0]);

        let si = iter.next().unwrap();
        assert_eq!(si.simulation_id(), 2);
        assert_eq!(si.simulation_indices(), &[0, 1, 1]);

        // Test final index
        let si = iter.last().unwrap();
        assert_eq!(si.simulation_id(), 3);
        assert_eq!(si.simulation_indices(), &[1, 1, 2]);
    }

    /// A domain of group `A` (size 2, labelled) and group `B` (size 3), with an optional subset
    /// of `B`.
    fn ab_domain(b_subset: Option<Vec<usize>>) -> ScenarioDomain {
        let mut a = ScenarioGroupBuilder::new("A", 2);
        a.with_labels(&["wet", "dry"]);
        let mut b = ScenarioGroupBuilder::new("B", 3);
        if let Some(indices) = b_subset {
            b.with_subset_indices(indices);
        }
        let mut builder = ScenarioDomainBuilder::default();
        builder.with_group(a).with_group(b);
        builder.build().unwrap()
    }

    /// Each kind of selection keeps the scenarios with a chosen index in every filtered group.
    #[test]
    fn test_select() {
        let domain = ab_domain(None);
        // Scenarios are ordered with the last group varying fastest: (A, B) = (0, 0), (0, 1), ...
        let select = |filter: ScenarioFilter| domain.select(&filter).unwrap();

        let selection = select(ScenarioFilter::new().group("B", ScenarioGroupSelection::Slice { start: 1, end: 3 }));
        assert_eq!(selection.positions(), &[1, 2, 4, 5]);
        assert_eq!(selection.unsimulated(), &[]);

        let selection = select(ScenarioFilter::new().group("A", ScenarioGroupSelection::Labels(vec!["dry".into()])));
        assert_eq!(selection.positions(), &[3, 4, 5]);

        let selection = select(
            ScenarioFilter::new()
                .group("A", ScenarioGroupSelection::Indices(vec![0]))
                .group("B", ScenarioGroupSelection::Indices(vec![2, 0])),
        );
        assert_eq!(selection.positions(), &[0, 2]);

        // A filter naming no groups keeps every scenario.
        assert_eq!(select(ScenarioFilter::new()).positions(), &[0, 1, 2, 3, 4, 5]);
    }

    /// The filter selects by the schema's indices, and reports those that are not simulated.
    #[test]
    fn test_select_reports_unsimulated() {
        let domain = ab_domain(Some(vec![1, 2]));
        let selection = domain
            .select(&ScenarioFilter::new().group("B", ScenarioGroupSelection::Indices(vec![0, 2])))
            .unwrap();
        // The simulated scenarios are (A, B) = (0, 1), (0, 2), (1, 1), (1, 2).
        assert_eq!(selection.positions(), &[1, 3]);
        assert_eq!(selection.unsimulated(), &[("B".to_string(), vec![0])]);

        let error = domain
            .select(&ScenarioFilter::new().group("B", ScenarioGroupSelection::Indices(vec![0])))
            .unwrap_err();
        assert_eq!(error, ScenarioSelectionError::NoScenarios);
    }

    /// The filter works on a domain of specific combinations.
    #[test]
    fn test_select_with_combinations() {
        let mut builder = ScenarioDomainBuilder::default();
        builder
            .with_group(ScenarioGroupBuilder::new("A", 2))
            .with_group(ScenarioGroupBuilder::new("B", 3))
            .with_combinations::<usize>(vec![vec![0, 2], vec![1, 0], vec![1, 2]]);
        let domain = builder.build().unwrap();

        let selection = domain
            .select(&ScenarioFilter::new().group("B", ScenarioGroupSelection::Indices(vec![1, 2])))
            .unwrap();
        assert_eq!(selection.positions(), &[0, 2]);
        assert_eq!(selection.unsimulated(), &[("B".to_string(), vec![1])]);
    }

    #[test]
    fn test_select_errors() {
        let domain = ab_domain(None);
        let select = |filter: ScenarioFilter| domain.select(&filter).unwrap_err();

        assert_eq!(
            select(ScenarioFilter::new().group("C", ScenarioGroupSelection::Indices(vec![0]))),
            ScenarioSelectionError::GroupNotFound { name: "C".into() }
        );
        assert_eq!(
            select(
                ScenarioFilter::new()
                    .group("A", ScenarioGroupSelection::Indices(vec![0]))
                    .group("A", ScenarioGroupSelection::Indices(vec![1]))
            ),
            ScenarioSelectionError::DuplicateGroup { group: "A".into() }
        );
        assert_eq!(
            select(ScenarioFilter::new().group("B", ScenarioGroupSelection::Indices(vec![3]))),
            ScenarioSelectionError::IndexOutOfRange {
                group: "B".into(),
                size: 3,
                index: 3
            }
        );
        assert_eq!(
            select(ScenarioFilter::new().group("B", ScenarioGroupSelection::Slice { start: 2, end: 4 })),
            ScenarioSelectionError::InvalidSlice {
                group: "B".into(),
                size: 3,
                start: 2,
                end: 4
            }
        );
        assert_eq!(
            select(ScenarioFilter::new().group("B", ScenarioGroupSelection::Labels(vec!["x".into()]))),
            ScenarioSelectionError::NoLabels { group: "B".into() }
        );
        assert_eq!(
            select(ScenarioFilter::new().group("A", ScenarioGroupSelection::Labels(vec!["damp".into()]))),
            ScenarioSelectionError::LabelNotFound {
                group: "A".into(),
                label: "damp".into()
            }
        );
        assert_eq!(
            select(ScenarioFilter::new().group("A", ScenarioGroupSelection::Indices(vec![]))),
            ScenarioSelectionError::NoScenarios
        );
    }
}
