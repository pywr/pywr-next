mod lp_batch;
mod ordering;
mod structure;

pub use lp_batch::{LpBatch, LpBatchError};
use nalgebra_sparse::csr::CsrMatrix;
pub use ordering::minimum_degree_order;
pub use structure::MatrixStructure;

/// How the solve of a single linear program ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LpOutcome {
    /// The program met its tolerances.
    Optimal,
    /// The iteration limit was reached first. This is also the outcome of a solve that has not
    /// finished.
    #[default]
    IterationLimit,
    /// The program has no feasible point.
    PrimalInfeasible,
    /// The objective can be made as large as you like.
    DualInfeasible,
    /// The iterates were lost to rounding error or overflow.
    NumericalError,
}

impl std::fmt::Display for LpOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Optimal => "is optimal",
            Self::IterationLimit => "reached the iteration limit",
            Self::PrimalInfeasible => "is infeasible",
            Self::DualInfeasible => "is unbounded",
            Self::NumericalError => "failed for numerical reasons",
        };
        f.write_str(text)
    }
}

/// The outcome of solving a single linear program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LpStatus {
    /// The number of path-following steps taken before the solve stopped.
    pub iterations: u32,
    /// How the solve ended.
    pub outcome: LpOutcome,
}

impl LpStatus {
    /// Whether the program met its tolerances.
    pub fn converged(&self) -> bool {
        self.outcome == LpOutcome::Optimal
    }
}

/// The pattern of the Cholesky factor `L` of `A D A^T`, by rows and by columns.
#[derive(Debug, Clone, PartialEq)]
pub struct CholeskyPattern {
    /// `L` by rows: the columns of each row's entries in increasing order. Each row's last entry
    /// is its diagonal.
    pub row_offsets: Vec<usize>,
    pub row_cols: Vec<usize>,
    /// `L` by columns: the rows of each column's entries in increasing order. Each column's first
    /// entry is its diagonal.
    pub col_offsets: Vec<usize>,
    pub col_rows: Vec<usize>,
    /// The position in the column form of each entry of the row form.
    pub row_to_col: Vec<usize>,
}

impl CholeskyPattern {
    /// Find the pattern of `L` for a matrix `A` whose rows are in the order they are to be
    /// factorised.
    ///
    /// The pattern is found from the elimination tree of `A A^T`: row `i` of `L` holds every row
    /// on the paths up the tree from the rows that share a column with row `i` in `A`. The work is
    /// proportional to the size of `L` rather than to every pair of rows. Every row of `L` has its
    /// diagonal, even a row that is empty in `A`.
    pub fn from_matrix<T>(a: &CsrMatrix<T>) -> Self {
        const NONE: usize = usize::MAX;
        let n = a.nrows();
        let offsets = a.row_offsets();
        let row_cols = |i: usize| &a.col_indices()[offsets[i]..offsets[i + 1]];

        // The rows with an entry in each column, in order.
        let mut col_rows: Vec<Vec<usize>> = vec![Vec::new(); a.ncols()];
        for i in 0..n {
            for &k in row_cols(i) {
                col_rows[k].push(i);
            }
        }

        // The rows before `i` that share a column with it, possibly repeated.
        let col_rows = &col_rows;
        let earlier_neighbours = move |i: usize| {
            row_cols(i)
                .iter()
                .flat_map(move |&k| col_rows[k].iter().copied().take_while(move |&j| j < i))
        };

        // The elimination tree, by Liu's algorithm with path compression.
        let mut parent = vec![NONE; n];
        let mut ancestor = vec![NONE; n];
        for i in 0..n {
            for j in earlier_neighbours(i) {
                let mut r = j;
                while ancestor[r] != NONE && ancestor[r] != i {
                    let next = ancestor[r];
                    ancestor[r] = i;
                    r = next;
                }
                if ancestor[r] == NONE {
                    ancestor[r] = i;
                    parent[r] = i;
                }
            }
        }

        // The pattern by rows: each row is the union of the paths up the tree from its earlier
        // neighbours, which all reach the row itself.
        let mut l_row_offsets = vec![0];
        let mut l_row_cols = Vec::new();
        let mut mark = vec![NONE; n];
        let mut row_pattern = Vec::new();
        for i in 0..n {
            row_pattern.clear();
            for j in earlier_neighbours(i) {
                let mut v = j;
                while v != i && mark[v] != i {
                    mark[v] = i;
                    row_pattern.push(v);
                    v = parent[v];
                }
            }
            row_pattern.sort_unstable();
            l_row_cols.extend_from_slice(&row_pattern);
            l_row_cols.push(i);
            l_row_offsets.push(l_row_cols.len());
        }

        // The pattern by columns; visiting the rows in order sorts each column.
        let mut col_offsets = vec![0; n + 1];
        for &j in &l_row_cols {
            col_offsets[j + 1] += 1;
        }
        for j in 0..n {
            col_offsets[j + 1] += col_offsets[j];
        }
        let mut next = col_offsets.clone();
        let mut l_col_rows = vec![0; l_row_cols.len()];
        let mut row_to_col = vec![0; l_row_cols.len()];
        for i in 0..n {
            let (start, end) = (l_row_offsets[i], l_row_offsets[i + 1]);
            for (position, &j) in row_to_col[start..end].iter_mut().zip(&l_row_cols[start..end]) {
                l_col_rows[next[j]] = i;
                *position = next[j];
                next[j] += 1;
            }
        }

        Self {
            row_offsets: l_row_offsets,
            row_cols: l_row_cols,
            col_offsets,
            col_rows: l_col_rows,
            row_to_col,
        }
    }

    /// The number of entries in `L`.
    pub fn len(&self) -> usize {
        self.row_cols.len()
    }

    pub fn is_empty(&self) -> bool {
        self.row_cols.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pattern of `L` by rows, found by testing every pair of rows: `L[i, j]` is an entry if
    /// rows `i` and `j` of `A` share a column, or if rows `i` and `j` of `L` share an earlier
    /// column. This is how the pattern was found before the elimination tree was used.
    fn reference(a: &CsrMatrix<f64>) -> (Vec<usize>, Vec<usize>) {
        let shares = |x: &[usize], y: &[usize]| x.iter().any(|k| y.binary_search(k).is_ok());
        let mut row_offsets = vec![0];
        let mut row_cols: Vec<usize> = Vec::new();
        for i in 0..a.nrows() {
            let start = row_cols.len();
            for j in 0..=i {
                // Every row has its diagonal.
                let entry = i == j || shares(a.row(i).col_indices(), a.row(j).col_indices()) || {
                    // Row `i`'s entries so far are those before column `j`.
                    let earlier_j: Vec<usize> = row_cols[row_offsets[j]..row_offsets[j + 1]]
                        .iter()
                        .copied()
                        .filter(|&k| k < j)
                        .collect();
                    shares(&row_cols[start..], &earlier_j)
                };
                if entry {
                    row_cols.push(j);
                }
            }
            row_offsets.push(row_cols.len());
        }
        (row_offsets, row_cols)
    }

    fn assert_matches_reference(a: &CsrMatrix<f64>) {
        let pattern = CholeskyPattern::from_matrix(a);
        let (row_offsets, row_cols) = reference(a);
        assert_eq!(pattern.row_offsets, row_offsets);
        assert_eq!(pattern.row_cols, row_cols);

        // The column form holds the same entries.
        for i in 0..a.nrows() {
            for entry in pattern.row_offsets[i]..pattern.row_offsets[i + 1] {
                let j = pattern.row_cols[entry];
                let position = pattern.row_to_col[entry];
                assert!(pattern.col_offsets[j] <= position && position < pattern.col_offsets[j + 1]);
                assert_eq!(pattern.col_rows[position], i);
            }
        }
        for j in 0..a.nrows() {
            // Each column starts with its diagonal and is in increasing order.
            let rows = &pattern.col_rows[pattern.col_offsets[j]..pattern.col_offsets[j + 1]];
            assert_eq!(rows[0], j);
            assert!(rows.windows(2).all(|w| w[0] < w[1]));
        }
    }

    /// A random sparse matrix, from a simple deterministic generator.
    fn random_matrix(seed: u64, nrows: usize, ncols: usize, per_row: usize) -> CsrMatrix<f64> {
        let mut state = seed;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        let mut row_offsets = vec![0];
        let mut col_indices = Vec::new();
        for _ in 0..nrows {
            let mut cols: Vec<usize> = (0..1 + next() % per_row).map(|_| next() % ncols).collect();
            cols.sort_unstable();
            cols.dedup();
            col_indices.extend(cols);
            row_offsets.push(col_indices.len());
        }
        let values = vec![1.0; col_indices.len()];
        CsrMatrix::try_from_csr_data(nrows, ncols, row_offsets, col_indices, values).unwrap()
    }

    #[test]
    fn matches_the_pairwise_pattern() {
        // A dense matrix, a diagonal one and a small sparse one.
        let dense = CsrMatrix::try_from_csr_data(2, 3, vec![0, 3, 6], vec![0, 1, 2, 0, 1, 2], vec![1.0; 6]).unwrap();
        let diagonal = CsrMatrix::try_from_csr_data(3, 3, vec![0, 1, 2, 3], vec![0, 1, 2], vec![1.0; 3]).unwrap();
        let sparse =
            CsrMatrix::try_from_csr_data(3, 4, vec![0, 2, 4, 6], vec![0, 2, 1, 3, 0, 2], vec![1.0; 6]).unwrap();
        for a in [&dense, &diagonal, &sparse] {
            assert_matches_reference(a);
        }
        for seed in 0..50 {
            assert_matches_reference(&random_matrix(seed, 40, 60, 4));
            assert_matches_reference(&random_matrix(seed + 1000, 80, 50, 3));
        }
    }

    #[test]
    fn empty_row_has_a_diagonal() {
        let a = CsrMatrix::try_from_csr_data(3, 2, vec![0, 1, 1, 2], vec![0, 1], vec![1.0, 1.0]).unwrap();
        let pattern = CholeskyPattern::from_matrix(&a);
        assert_eq!(pattern.row_offsets, vec![0, 1, 2, 3]);
        assert_eq!(pattern.row_cols, vec![0, 1, 2]);
    }
}
