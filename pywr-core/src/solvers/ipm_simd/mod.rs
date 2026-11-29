mod settings;

use crate::clock::Instant;
use crate::network::{EdgeIndex, Network};
use crate::node::{Node, NodeBounds, NodeType};
use crate::solvers::col_edge_map::{ColumnEdgeMap, ColumnEdgeMapBuilder};
use crate::solvers::ipm_status::record_lp_status;
use crate::solvers::{
    MultiStateSolver, MultiStateSolverConfig, SolverFeatures, SolverSetupError, SolverSolveError, SolverTimings,
};
use crate::state::State;
use crate::timestep::Timestep;
use ipm_simd::{PathFollowingDirectSimdSolver, Tolerances};
use rayon::iter::IndexedParallelIterator;
use rayon::iter::ParallelIterator;
use rayon::prelude::ParallelSliceMut;
pub use settings::{SimdIpmSolverSettings, SimdIpmSolverSettingsBuilder};
use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use wide::f64x4;

#[derive(Debug)]
struct Matrix {
    row_starts: Vec<usize>,
    columns: Vec<usize>,
    elements: Vec<f64>,
}

impl Default for Matrix {
    fn default() -> Self {
        Self {
            row_starts: vec![0usize],
            columns: Vec::new(),
            elements: Vec::new(),
        }
    }
}

impl Matrix {
    fn add_row(&mut self, row: RowBuilder) {
        let prev_row_start = *self.row_starts.get(&self.row_starts.len() - 1).unwrap();
        self.row_starts.push(prev_row_start + row.columns.len());
        for (column, value) in row.columns {
            self.columns.push(column);
            self.elements.push(value);
        }
    }

    pub fn nrows(&self) -> usize {
        self.row_starts.len() - 1
    }
}

struct Lp {
    inequality: Matrix,
    equality: Matrix,
    num_cols: usize,
    /// The lower bound of every row, inequality rows first. One scenario per lane.
    row_lower: Vec<f64x4>,
    /// The upper bound of every row, inequality rows first. One scenario per lane.
    row_upper: Vec<f64x4>,
    col_obj_coef: Vec<f64x4>,
}

/// Pack a value for each scenario into the lanes of a SIMD vector.
///
/// If there are fewer scenarios than lanes the last value is repeated.
fn pack_lanes(values: &[f64]) -> f64x4 {
    match values {
        [] => panic!("No values were given for the SIMD lanes."),
        values if values.len() > 4 => panic!("More values were given than there are SIMD lanes."),
        values => {
            let last = values[values.len() - 1];
            f64x4::from(std::array::from_fn::<f64, 4, _>(|lane| {
                *values.get(lane).unwrap_or(&last)
            }))
        }
    }
}

impl Lp {
    /// Zero all objective coefficients.
    fn zero_obj_coefficients(&mut self) {
        self.col_obj_coef.fill(f64x4::splat(0.0));
    }

    pub fn add_obj_coefficient(&mut self, col: usize, obj_coef: &[f64]) {
        self.col_obj_coef[col] += pack_lanes(obj_coef);
    }

    /// Remove the bounds from every inequality row.
    fn reset_row_bounds(&mut self) {
        let num_rows = self.inequality.nrows();
        self.row_lower[..num_rows].fill(f64x4::splat(f64::NEG_INFINITY));
        self.row_upper[..num_rows].fill(f64x4::splat(f64::INFINITY));
    }

    /// Tighten the bounds of a row to at least `lb` and at most `ub`, given for each scenario.
    ///
    /// A row can be shared by several nodes, in which case it takes the tightest of their bounds.
    pub fn apply_row_bounds(&mut self, row: usize, lb: &[f64], ub: &[f64]) {
        self.row_lower[row] = self.row_lower[row].max(pack_lanes(lb));
        self.row_upper[row] = self.row_upper[row].min(pack_lanes(ub));
    }

    fn get_full_matrix(&self) -> Matrix {
        // Start with the inequality matrix
        // Remove last entry from the row starts, this will be the offset added to the second matrix
        let (last, row_starts) = self.inequality.row_starts.split_last().unwrap();
        let mut row_starts = row_starts.to_vec();

        let mut columns = self.inequality.columns.clone();
        let mut elements = self.inequality.elements.clone();

        // Append the equality matrix
        row_starts.extend(self.equality.row_starts.iter().map(|i| last + i));
        columns.extend(&self.equality.columns);
        elements.extend(&self.equality.elements);

        Matrix {
            row_starts,
            columns,
            elements,
        }
    }
}

struct LpBuilder {
    inequality: Vec<RowBuilder>,
    equality: Vec<RowBuilder>,
    num_cols: usize,
}

impl LpBuilder {
    fn new() -> Self {
        Self {
            inequality: Vec::new(),
            equality: Vec::new(),
            num_cols: 0,
            // row_upper: Vec::new(),
            // Pre-allocate array for the objective coefficients
            // col_obj_coef: vec![0.0; num_lps * num_cols],
        }
    }

    fn add_column(&mut self) {
        self.num_cols += 1;
    }

    fn add_row(&mut self, row: RowBuilder) -> Option<usize> {
        match &row.upper {
            Bounds::Upper => {
                // let row_id = self.inequality.len();
                // self.inequality.push(row);
                // Some(row_id)

                match self.inequality.iter().position(|r| r == &row) {
                    Some(row_id) => Some(row_id),
                    None => {
                        // No row found, add a new one.
                        let row_id = self.inequality.len();
                        self.inequality.push(row);
                        Some(row_id)
                    }
                }
            }
            Bounds::Fixed => {
                self.equality.push(row);
                None
            }
        }
    }

    /// Build the LP into a final sparse form
    fn build(self) -> Lp {
        let num_rows = self.equality.len() + self.inequality.len();

        // By using chunks we make sure any scenarios that do not divide in to the number
        // of lanes are padded at the end.
        // let row_range: Vec<_> = (0..num_rows).collect();
        // Equality rows are fixed at zero; the bounds of the inequality rows are set each solve.
        let row_lower = (0..num_rows).map(|_| f64x4::splat(0.0)).collect();
        let row_upper = (0..num_rows).map(|_| f64x4::splat(0.0)).collect();

        // let col_range: Vec<_> = (0..self.num_cols).collect();
        let col_obj_coef = (0..self.num_cols).map(|_| f64x4::splat(0.0)).collect();

        // println!("Number of columns: {}", self.num_cols);
        // println!("Number of rows: {num_rows}");
        // println!("Number of inequality rows: {}", self.inequality.len());
        // println!("Number of equality rows: {}", self.equality.len());
        // println!("Number of LPs: {}", self.num_lps);

        // Build the two matrices
        let mut inequality = Matrix::default();
        let mut equality = Matrix::default();

        for row in self.inequality.into_iter() {
            // Current last entry of the inequality bounds
            // let idx = inequality.nrows() * self.num_lps;
            // Add the row to the matrix
            inequality.add_row(row);
            // Extend the inequality bounds before the equality bounds
            // let values = vec![B_MAX; self.num_lps];
            // row_upper.splice(idx..idx, values.into_iter());
        }

        for row in self.equality.into_iter() {
            equality.add_row(row);
            // Equality constraints default to zero bounds
            // row_upper.extend(vec![0.0; self.num_lps]);
        }

        // println!("Inequality: {:?}", inequality);
        // println!("Equality: {:?}", equality);

        Lp {
            inequality,
            equality,
            num_cols: self.num_cols,
            row_lower,
            row_upper,
            col_obj_coef,
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq)]
enum Bounds {
    Upper,
    Fixed,
}

#[derive(Debug, Clone, PartialEq)]
struct RowBuilder {
    upper: Bounds,
    columns: BTreeMap<usize, f64>,
}

impl RowBuilder {
    fn fixed() -> Self {
        Self {
            upper: Bounds::Fixed,
            columns: BTreeMap::new(),
        }
    }

    fn upper() -> Self {
        Self {
            upper: Bounds::Upper,
            columns: BTreeMap::new(),
        }
    }

    /// Add an element to the row
    ///
    /// If the column already exists `value` will be added to the existing coefficient.
    fn add_element(&mut self, column: usize, value: f64) {
        if !value.is_finite() {
            panic!("Row factor is non-finite.");
        }
        *self.columns.entry(column).or_insert(0.0) += value;
    }
}

struct BuiltSolver {
    lp: Lp,
    col_edge_map: ColumnEdgeMap<usize>,
    node_constraints_row_ids: Vec<usize>,
}

impl BuiltSolver {
    pub fn col_obj_coef(&self) -> &[f64x4] {
        &self.lp.col_obj_coef
    }

    pub fn row_lower(&self) -> &[f64x4] {
        &self.lp.row_lower
    }

    pub fn row_upper(&self) -> &[f64x4] {
        &self.lp.row_upper
    }

    pub fn col_for_edge(&self, edge_index: &EdgeIndex) -> usize {
        self.col_edge_map.col_for_edge(edge_index)
    }

    fn update(
        &mut self,
        network: &Network,
        timestep: &Timestep,
        states: &[State],
        timings: &mut SolverTimings,
    ) -> Result<(), SolverSolveError> {
        let start_objective_update = Instant::now();
        self.update_edge_objectives(network, timestep, states)?;
        timings.update_objective += start_objective_update.elapsed();

        let start_constraint_update = Instant::now();

        self.lp.reset_row_bounds();
        self.update_node_constraint_bounds(network, timestep, states)?;
        // self.update_aggregated_node_constraint_bounds(network, state)?;
        timings.update_constraints += start_constraint_update.elapsed();

        Ok(())
    }

    /// Update edge objective coefficients
    fn update_edge_objectives(
        &mut self,
        network: &Network,
        timestep: &Timestep,
        states: &[State],
    ) -> Result<(), SolverSolveError> {
        self.lp.zero_obj_coefficients();
        for edge in network.edges() {
            // Collect all of the costs for all states together
            let cost = states
                .iter()
                .map(|s| {
                    edge.cost(network.nodes(), network, timestep, s)
                        .map(|c| if c != 0.0 { -c } else { 0.0 })
                })
                .collect::<Result<Vec<f64>, _>>()
                .map_err(|source| {
                    let from_node = match network.get_node(&edge.from_node_index()) {
                        Some(n) => n,
                        None => return SolverSolveError::NodeIndexNotFound(edge.from_node_index()),
                    };

                    let to_node = match network.get_node(&edge.to_node_index()) {
                        Some(n) => n,
                        None => return SolverSolveError::NodeIndexNotFound(edge.to_node_index()),
                    };

                    SolverSolveError::EdgeError {
                        from_name: from_node.name().to_string(),
                        from_sub_name: from_node.sub_name().map(|s| s.to_string()),
                        to_name: to_node.name().to_string(),
                        to_sub_name: to_node.sub_name().map(|s| s.to_string()),
                        source,
                    }
                })?;

            let col = self.col_for_edge(&edge.index());
            self.lp.add_obj_coefficient(col, &cost);
        }
        Ok(())
    }

    /// Update node constraints
    fn update_node_constraint_bounds(
        &mut self,
        network: &Network,
        timestep: &Timestep,
        states: &[State],
    ) -> Result<(), SolverSolveError> {
        let mut row_ids = self.node_constraints_row_ids.iter();

        let dt = timestep.days();

        for node in network.nodes() {
            match node.node_type() {
                NodeType::Input | NodeType::Output | NodeType::Link => {
                    if !node.is_max_flow_unconstrained().unwrap() {
                        // Flow nodes will only respect the upper bounds
                        let ub: Vec<f64> = states
                            .iter()
                            .map(|state| {
                                // Only the maximum flow is applied. A model with a minimum flow
                                // requires `SolverFeatures::NodeMinFlow`, which this solver lacks.
                                match node.get_bounds(network, state).expect("Failed to get node bounds.") {
                                    NodeBounds::Flow(bounds) => bounds.max_flow,
                                    _ => panic!("Flow bounds expected for Input, Output and Link nodes."),
                                }
                            })
                            .collect();
                        let lb = vec![f64::NEG_INFINITY; ub.len()];
                        // Apply the bounds to LP
                        self.lp
                            .apply_row_bounds(*row_ids.next().unwrap(), lb.as_slice(), ub.as_slice());
                    }
                }
                NodeType::Storage => {
                    // The net inflow to a storage node is bounded below by the volume that can
                    // be released and above by the volume that can be stored.
                    //
                    // The flows from an interior point method are not exact, so a node's volume
                    // can drift a little outside its limits. Neither volume is allowed to be
                    // negative, as that would ask the node to release from empty or store when
                    // full, and the program would be infeasible.
                    let (lb, ub): (Vec<_>, Vec<_>) = states
                        .iter()
                        .map(
                            |state| match node.get_bounds(network, state).expect("Failed to get node bounds.") {
                                NodeBounds::Volume(bounds) => {
                                    (-bounds.available.max(0.0) / dt, bounds.missing.max(0.0) / dt)
                                }
                                _ => panic!("Volume bounds expected for Storage nodes."),
                            },
                        )
                        .unzip();
                    self.lp
                        .apply_row_bounds(*row_ids.next().unwrap(), lb.as_slice(), ub.as_slice());
                }
            }
        }

        Ok(())
    }
}

struct SolverBuilder {
    builder: LpBuilder,
    col_edge_map: ColumnEdgeMapBuilder<usize>,
    // start_node_constraints: Option<usize>,
    // start_agg_node_constraints: Option<usize>,
    // start_agg_node_factor_constraints: Option<usize>,
    // start_virtual_storage_constraints: Option<usize>,
}

impl SolverBuilder {
    fn new() -> Self {
        Self {
            builder: LpBuilder::new(),
            col_edge_map: ColumnEdgeMapBuilder::default(),
        }
    }

    pub fn col_for_edge(&self, edge_index: &EdgeIndex) -> usize {
        self.col_edge_map.col_for_edge(edge_index)
    }

    fn create(mut self, network: &Network) -> Result<BuiltSolver, SolverSetupError> {
        // Create the columns
        self.create_columns(network)?;

        // Create edge mass balance constraints
        self.create_mass_balance_constraints(network);
        // Create the nodal constraints
        let node_constraints_row_ids = self.create_node_constraints(network);
        // // Create the aggregated node constraints
        // builder.create_aggregated_node_constraints(network);
        // // Create the aggregated node factor constraints
        // builder.create_aggregated_node_factor_constraints(network);
        // // Create virtual storage constraints
        // builder.create_virtual_storage_constraints(network);

        Ok(BuiltSolver {
            lp: self.builder.build(),
            col_edge_map: self.col_edge_map.build(),
            node_constraints_row_ids,
        })
    }

    /// Create the columns in the linear program.
    ///
    /// Typically each edge will have its own column. However, we use the mass-balance information
    /// to collapse edges (and their columns) where they are trivially the same. I.e. if there
    /// is a single incoming edge and outgoing edge at a link node.
    fn create_columns(&mut self, network: &Network) -> Result<(), SolverSetupError> {
        // One column per edge
        let ncols = network.edges().len();
        if ncols < 1 {
            return Err(SolverSetupError::NoEdgesDefined);
        }

        for edge in network.edges().iter() {
            let edge_index = edge.index();
            let from_node = network
                .get_node(&edge.from_node_index)
                .ok_or(SolverSetupError::NodeIndexNotFound(edge.from_node_index))?;

            if let NodeType::Link = from_node.node_type() {
                // We only look at link nodes; there should be no output nodes as a
                // "from_node" and input nodes will have no upstream edges
                let incoming_edges = from_node.get_incoming_edges()?;
                // NB `edge` should be one of these outgoing edges
                let outgoing_edges = from_node.get_outgoing_edges()?;
                assert!(outgoing_edges.contains(&edge_index));
                if (incoming_edges.len() == 1) && (outgoing_edges.len() == 1) {
                    // Because of the mass-balance constraint these two edges must be equal to
                    // one another.
                    self.col_edge_map.add_equal_edges(edge_index, incoming_edges[0]);
                } else {
                    // Otherwise this edge has a more complex relationship with its upstream
                    self.col_edge_map.add_simple_edge(edge_index);
                }
            } else {
                // Other upstream node types mean the edge is added normally
                self.col_edge_map.add_simple_edge(edge_index);
            }
        }

        // Add columns set the columns as x >= 0.0 (i.e. no upper bounds)
        for _ in 0..self.col_edge_map.ncols() {
            self.builder.add_column();
        }

        Ok(())
    }

    /// Create mass balance constraints for each edge
    fn create_mass_balance_constraints(&mut self, network: &Network) {
        for node in network.nodes() {
            // Only link nodes create mass-balance constraints

            if let NodeType::Link = node.node_type() {
                let mut row = RowBuilder::fixed();
                let incoming_edges = node.get_incoming_edges().unwrap();
                let outgoing_edges = node.get_outgoing_edges().unwrap();

                // TODO check for length >= 1

                for edge in incoming_edges {
                    let column = self.col_for_edge(edge);
                    row.add_element(column, 1.0);
                }
                for edge in outgoing_edges {
                    let column = self.col_for_edge(edge);
                    row.add_element(column, -1.0);
                }

                if row.columns.is_empty() {
                    panic!("Row contains no columns!")
                } else if row.columns.len() == 1 {
                    // Skip this row because the edges must be mapped to the same column
                } else {
                    self.builder.add_row(row);
                }
            }
        }
    }

    fn add_node(&mut self, node: &Node, factor: f64, row: &mut RowBuilder) {
        match node.node_type() {
            NodeType::Link => {
                for edge in node.get_outgoing_edges().unwrap() {
                    let column = self.col_for_edge(edge);
                    row.add_element(column, factor);
                }
            }
            NodeType::Input => {
                for edge in node.get_outgoing_edges().unwrap() {
                    let column = self.col_for_edge(edge);
                    row.add_element(column, factor);
                }
            }
            NodeType::Output => {
                for edge in node.get_incoming_edges().unwrap() {
                    let column = self.col_for_edge(edge);
                    row.add_element(column, factor);
                }
            }
            NodeType::Storage => {
                for edge in node.get_incoming_edges().unwrap() {
                    let column = self.col_for_edge(edge);
                    row.add_element(column, factor);
                }
                for edge in node.get_outgoing_edges().unwrap() {
                    let column = self.col_for_edge(edge);
                    row.add_element(column, -factor);
                }
            }
        }
    }

    /// Create node constraints
    ///
    /// One constraint is created per node to enforce any constraints (flow or storage)
    /// that it may define.
    fn create_node_constraints(&mut self, network: &Network) -> Vec<usize> {
        let mut row_ids = Vec::with_capacity(network.nodes().len());

        for node in network.nodes() {
            match node.node_type() {
                NodeType::Input | NodeType::Output | NodeType::Link => {
                    // Only create node constraints for nodes that could become constrained
                    if !node.is_max_flow_unconstrained().unwrap() {
                        // Create empty arrays to store the matrix data
                        let mut row = RowBuilder::upper();
                        self.add_node(node, 1.0, &mut row);

                        let row_id = self.builder.add_row(row.clone()).unwrap();
                        row_ids.push(row_id);
                    }
                }
                NodeType::Storage => {
                    // A storage node has one row for its net inflow, bounded on both sides.
                    let mut row = RowBuilder::upper();
                    self.add_node(node, 1.0, &mut row);
                    let row_id = self.builder.add_row(row).unwrap();
                    row_ids.push(row_id);
                }
            }
        }

        row_ids
    }
}

pub struct SimdIpmF64Solver {
    built: Vec<BuiltSolver>,
    ipm: Vec<PathFollowingDirectSimdSolver>,
    tolerances: Tolerances,
    max_iterations: NonZeroUsize,
    num_scenarios: usize,
}

impl MultiStateSolverConfig for SimdIpmSolverSettings {
    type Solver = SimdIpmF64Solver;

    fn name(&self) -> &'static str {
        "ipm-simd"
    }

    fn features(&self) -> &'static [SolverFeatures] {
        &[]
    }

    fn setup(&self, network: &Network, num_scenarios: usize) -> Result<Box<Self::Solver>, SolverSetupError> {
        let mut built_solvers = Vec::new();
        let mut ipms = Vec::new();

        for _ in (0..num_scenarios).collect::<Vec<_>>().chunks(4) {
            let builder = SolverBuilder::new();
            let built = builder.create(network)?;

            let matrix = built.lp.get_full_matrix();
            let num_rows = matrix.row_starts.len() - 1;
            let num_cols = built.lp.num_cols;

            let ipm = PathFollowingDirectSimdSolver::from_data(
                num_rows,
                num_cols,
                matrix.row_starts,
                matrix.columns,
                matrix.elements,
            );

            built_solvers.push(built);
            ipms.push(ipm)
        }

        Ok(Box::new(Self::Solver {
            built: built_solvers,
            ipm: ipms,
            tolerances: self.tolerances(),
            max_iterations: self.max_iterations(),
            num_scenarios,
        }))
    }
}

impl SimdIpmF64Solver {
    /// The linear programs most recently given to the interior point method.
    ///
    /// There is one program per scenario, holding the row bounds and costs from the last call to
    /// [`MultiStateSolver::solve`]. This is used to capture programs for the benchmarks and
    /// tests of the interior point method.
    pub fn lp_batch(&self, name: &str) -> ipm_simd::LpBatch {
        let first = self.built.first().expect("The solver was set up with no scenarios.");
        let matrix = first.lp.get_full_matrix();
        let num_rows = matrix.nrows();
        let num_cols = first.lp.num_cols;

        // A bound the solver treats as infinite is recorded as no bound.
        let bound = |value: f64| (value.abs() < ipm_simd::INFINITE_BOUND).then_some(value);

        let mut row_lower = Vec::with_capacity(self.num_scenarios);
        let mut row_upper = Vec::with_capacity(self.num_scenarios);
        let mut c = Vec::with_capacity(self.num_scenarios);

        for (chunk, built) in self.built.iter().enumerate() {
            // The last chunk may have fewer scenarios than lanes; the spare lanes are padding.
            let num_lanes = (self.num_scenarios - chunk * 4).min(4);
            for lane in 0..num_lanes {
                row_lower.push(built.row_lower().iter().map(|v| bound(v.as_array()[lane])).collect());
                row_upper.push(built.row_upper().iter().map(|v| bound(v.as_array()[lane])).collect());
                c.push(built.col_obj_coef().iter().map(|v| v.as_array()[lane]).collect());
            }
        }

        ipm_simd::LpBatch {
            name: name.to_string(),
            num_rows,
            num_cols,
            row_offsets: matrix.row_starts,
            col_indices: matrix.columns,
            values: matrix.elements,
            row_lower,
            row_upper,
            c,
            reference_objective: Vec::new(),
        }
    }
}

impl MultiStateSolver for SimdIpmF64Solver {
    fn solve(
        &mut self,
        network: &Network,
        timestep: &Timestep,
        states: &mut [State],
    ) -> Result<SolverTimings, SolverSolveError> {
        // The timings are summed over the chunks; when the chunks are solved in parallel this
        // is the total time across all threads, not the elapsed time.
        states
            .par_chunks_mut(4)
            .zip(&mut self.built)
            .zip(&mut self.ipm)
            .enumerate()
            .map(|(chunk, ((chunk_states, built), ipm))| {
                let mut timings = SolverTimings::default();

                built.update(network, timestep, chunk_states, &mut timings)?;

                let now = Instant::now();

                let solution = ipm.solve(
                    built.row_lower(),
                    built.row_upper(),
                    built.col_obj_coef(),
                    &self.tolerances,
                    self.max_iterations,
                );

                timings.solve += now.elapsed();

                // Lanes beyond the number of states are padding, and are not counted.
                record_lp_status(&solution.status[..chunk_states.len()], chunk * 4, &mut timings)?;

                let start_save_solution = Instant::now();

                // Reset the states before applying the flows
                for state in chunk_states.iter_mut() {
                    state.get_mut_network_state().reset();
                }

                for edge in network.edges() {
                    let col = built.col_for_edge(&edge.index());
                    let flows = solution.x[col];

                    for (state, flow) in chunk_states.iter_mut().zip(flows.as_array()) {
                        if !flow.is_finite() {
                            panic!("Non-finite flow encountered from solver. Edge: {edge:#?}, value: {flow}")
                        }
                        state.get_mut_network_state().add_flow(edge, timestep, *flow)?;
                    }
                }

                timings.save_solution += start_save_solution.elapsed();

                Ok(timings)
            })
            .try_reduce(SolverTimings::default, |a, b| Ok(a + b))
    }
}
