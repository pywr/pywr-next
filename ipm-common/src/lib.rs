mod lp_batch;
mod ordering;

pub use lp_batch::{InequalityForm, LpBatch, LpBatchError};
use nalgebra_sparse::csr::CsrMatrix;
pub use ordering::minimum_degree_order;
use std::cmp::Ordering;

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

/// The indices for the LDL decomposition of A*AT
#[derive(Debug)]
pub struct SparseNormalCholeskyIndices {
    pub anorm_indptr: Vec<u32>,
    pub anorm_indptr_i: Vec<u32>,
    pub anorm_indptr_j: Vec<u32>,
    pub anorm_indices: Vec<u32>,
    pub ldecomp_indptr: Vec<u32>,
    pub ldecomp_indptr_i: Vec<u32>,
    pub ldecomp_indptr_j: Vec<u32>,
    pub lindptr: Vec<u32>,
    pub ldiag_indptr: Vec<u32>,
    pub lindices: Vec<u32>,
    pub ltindptr: Vec<u32>,
    pub ltindices: Vec<u32>,
    pub ltmap: Vec<u32>,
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

impl SparseNormalCholeskyIndices {
    /// Find the structure of the Cholesky factor `L` of `A D A^T`, and the indices needed to
    /// compute it, for a matrix `A` whose rows are in the order they are to be factorised.
    ///
    /// The pattern of `L` is from [`CholeskyPattern::from_matrix`]. For each entry of `L` this also
    /// lists the products of entries of `A` that make the entry of `A D A^T`, and the products of
    /// earlier entries of `L` subtracted from it. These lists have one item for each operation of
    /// the factorisation, so they grow much faster than `L` itself.
    pub fn from_matrix<T>(a: &CsrMatrix<T>) -> Self {
        let index = |i: usize| -> u32 { i.try_into().expect("The factor has too many entries for its indices.") };
        let offsets = a.row_offsets();
        let row_cols = |i: usize| &a.col_indices()[offsets[i]..offsets[i + 1]];
        let pattern = CholeskyPattern::from_matrix(a);
        let n = a.nrows();
        let lindptr = &pattern.row_offsets;
        let lindices = &pattern.row_cols;

        let mut anorm_indptr = vec![0u32];
        let mut anorm_indptr_i = Vec::new();
        let mut anorm_indptr_j = Vec::new();
        let mut anorm_indices = Vec::new();
        let mut ldecomp_indptr = vec![0u32];
        let mut ldecomp_indptr_i: Vec<u32> = Vec::new();
        let mut ldecomp_indptr_j: Vec<u32> = Vec::new();

        for i in 0..n {
            let i_offset = offsets[i];
            let i_cols = row_cols(i);
            let i_start = lindptr[i];

            for entry in i_start..lindptr[i + 1] {
                let j = lindices[entry];

                // Columns that rows `i` and `j` of `A` share.
                let j_offset = offsets[j];
                let j_cols = row_cols(j);
                let (mut ii, mut jj) = (0, 0);
                while ii < i_cols.len() && jj < j_cols.len() {
                    match i_cols[ii].cmp(&j_cols[jj]) {
                        Ordering::Equal => {
                            anorm_indptr_i.push(index(i_offset + ii));
                            anorm_indptr_j.push(index(j_offset + jj));
                            anorm_indices.push(index(i_cols[ii]));
                            ii += 1;
                            jj += 1;
                        }
                        Ordering::Less => ii += 1,
                        Ordering::Greater => jj += 1,
                    }
                }
                anorm_indptr.push(index(anorm_indptr_i.len()));

                // Columns `k < j` that rows `i` and `j` of `L` share. Row `i`'s entries before
                // this one are exactly those with `k < j`.
                let (mut ii, ii_end) = (i_start, entry);
                let (mut jj, jj_end) = if i == j {
                    (i_start, entry)
                } else {
                    (lindptr[j], lindptr[j + 1] - 1)
                };
                while ii < ii_end && jj < jj_end {
                    match lindices[ii].cmp(&lindices[jj]) {
                        Ordering::Equal => {
                            ldecomp_indptr_i.push(index(ii));
                            ldecomp_indptr_j.push(index(jj));
                            ii += 1;
                            jj += 1;
                        }
                        Ordering::Less => ii += 1,
                        Ordering::Greater => jj += 1,
                    }
                }
                ldecomp_indptr.push(index(ldecomp_indptr_i.len()));
            }
        }

        // The entry of `L` for each entry of `L^T`, which is `L` by columns.
        let mut ltmap = vec![0u32; pattern.len()];
        for (row_position, &col_position) in pattern.row_to_col.iter().enumerate() {
            ltmap[col_position] = index(row_position);
        }

        Self {
            anorm_indptr,
            anorm_indptr_i,
            anorm_indptr_j,
            anorm_indices,
            ldecomp_indptr,
            ldecomp_indptr_i,
            ldecomp_indptr_j,
            lindptr: lindptr.iter().map(|&i| index(i)).collect(),
            ldiag_indptr: (0..n).map(|i| index(lindptr[i + 1] - 1)).collect(),
            lindices: lindices.iter().map(|&i| index(i)).collect(),
            ltindptr: pattern.col_offsets.iter().map(|&i| index(i)).collect(),
            ltindices: pattern.col_rows.iter().map(|&i| index(i)).collect(),
            ltmap,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The original implementation, which tests every pair of rows, to check the new one against.
    fn reference<T>(a: &CsrMatrix<T>) -> SparseNormalCholeskyIndices {
        let mut anorm_indptr = vec![0u32];
        let mut anorm_indptr_i = Vec::new();
        let mut anorm_indptr_j = Vec::new();
        let mut anorm_indices = Vec::new();
        let mut ldecomp_indptr = vec![0u32];
        let mut ldecomp_indptr_i: Vec<u32> = Vec::new();
        let mut ldecomp_indptr_j: Vec<u32> = Vec::new();
        // Entries of the L matrix
        let mut lindptr = vec![0u32];
        let mut ldiag_indptr = Vec::new();
        let mut lindices: Vec<u32> = Vec::new();

        for i in 0..a.nrows() {
            for j in 0..=i {
                let i_offset = a.row_offsets()[i];
                let i_row = a.get_row(i).unwrap();
                let i_cols = i_row.col_indices();
                let j_offset = a.row_offsets()[j];
                let j_row = a.get_row(j).unwrap();
                let j_cols = j_row.col_indices();
                let mut non_zero = false;
                {
                    // Search for matching indices in the a matrix for element AAT[i, j]

                    let mut ii = 0usize;
                    let mut jj = 0usize;

                    while (ii < i_cols.len()) && (jj < j_cols.len()) {
                        let ik = i_cols[ii];
                        let jk = j_cols[jj];

                        match ik.cmp(&jk) {
                            Ordering::Equal => {
                                anorm_indptr_i.push((i_offset + ii) as u32);
                                anorm_indptr_j.push((j_offset + jj) as u32);
                                anorm_indices.push(ik as u32);
                                non_zero = true;
                                ii += 1;
                                jj += 1;
                            }
                            Ordering::Less => ii += 1,
                            Ordering::Greater => jj += 1,
                        }
                    }
                }

                // Now search for matching indices for the L[i, k]*L[j, k]
                let mut ii = lindptr[i] as usize;
                let mut jj = lindptr[j] as usize;
                let ii_max = lindices.len();

                let jj_max = if i == j { ii_max } else { lindptr[j + 1] as usize };

                while (ii < ii_max) && (jj < jj_max) {
                    let ik = lindices[ii];
                    let jk = lindices[jj];

                    match ik.cmp(&jk) {
                        Ordering::Equal => {
                            ldecomp_indptr_i.push(ii.try_into().expect("L decomposition index to overflow."));
                            ldecomp_indptr_j.push(jj.try_into().expect("L decomposition index to overflow."));
                            non_zero = true;
                            ii += 1;
                            jj += 1;
                        }
                        Ordering::Less => ii += 1,
                        Ordering::Greater => jj += 1,
                    }
                }

                if non_zero {
                    anorm_indptr.push(anorm_indptr_i.len() as u32);
                    ldecomp_indptr.push(ldecomp_indptr_i.len() as u32);
                    lindices.push(j as u32);
                }
                if i == j {
                    ldiag_indptr.push(lindices.len() as u32 - 1)
                }
            }
            lindptr.push(lindices.len() as u32)
        }

        let lvalues = vec![1.0; lindices.len()];
        let lower = CsrMatrix::try_from_csr_data(
            a.nrows(),
            a.nrows(),
            lindptr.iter().map(|r| *r as usize).collect::<Vec<_>>(),
            lindices.iter().map(|r| *r as usize).collect::<Vec<_>>(),
            lvalues,
        )
        .expect("Failed to create CSR data for Cholesky decomposition.");
        let lower_t = lower.transpose();

        let mut ltmap: Vec<_> = (0..lower.col_indices().len()).map(|i| i as u32).collect();
        ltmap.sort_by_key(|&i| lower.col_indices()[i as usize]);

        SparseNormalCholeskyIndices {
            anorm_indptr,
            anorm_indptr_i,
            anorm_indptr_j,
            anorm_indices,
            ldecomp_indptr,
            ldecomp_indptr_i,
            ldecomp_indptr_j,
            lindptr,
            ldiag_indptr,
            lindices,
            ltindptr: lower_t.row_offsets().iter().map(|r| *r as u32).collect::<Vec<_>>(),
            ltindices: lower_t.col_indices().iter().map(|r| *r as u32).collect::<Vec<_>>(),
            ltmap,
        }
    }

    /// Every structure found by the new implementation matches the original.
    fn assert_same(a: &CsrMatrix<f64>) {
        let new = SparseNormalCholeskyIndices::from_matrix(a);
        let old = reference(a);
        assert_eq!(new.lindptr, old.lindptr, "lindptr");
        assert_eq!(new.lindices, old.lindices, "lindices");
        assert_eq!(new.ldiag_indptr, old.ldiag_indptr, "ldiag_indptr");
        assert_eq!(new.anorm_indptr, old.anorm_indptr, "anorm_indptr");
        assert_eq!(new.anorm_indptr_i, old.anorm_indptr_i, "anorm_indptr_i");
        assert_eq!(new.anorm_indptr_j, old.anorm_indptr_j, "anorm_indptr_j");
        assert_eq!(new.anorm_indices, old.anorm_indices, "anorm_indices");
        assert_eq!(new.ldecomp_indptr, old.ldecomp_indptr, "ldecomp_indptr");
        assert_eq!(new.ldecomp_indptr_i, old.ldecomp_indptr_i, "ldecomp_indptr_i");
        assert_eq!(new.ldecomp_indptr_j, old.ldecomp_indptr_j, "ldecomp_indptr_j");
        assert_eq!(new.ltindptr, old.ltindptr, "ltindptr");
        assert_eq!(new.ltindices, old.ltindices, "ltindices");
        assert_eq!(new.ltmap, old.ltmap, "ltmap");
    }

    /// A random sparse matrix with no empty rows, from a simple deterministic generator.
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
    fn matches_the_original_implementation() {
        assert_same(&create_simple_csr_matrix());
        assert_same(&create_identity_like_csr());
        assert_same(&create_dense_csr());
        for seed in 0..50 {
            assert_same(&random_matrix(seed, 40, 60, 4));
            assert_same(&random_matrix(seed + 1000, 80, 50, 3));
        }
    }

    #[test]
    fn empty_row_has_a_diagonal() {
        let a = CsrMatrix::try_from_csr_data(3, 2, vec![0, 1, 1, 2], vec![0, 1], vec![1.0, 1.0]).unwrap();
        let indices = SparseNormalCholeskyIndices::from_matrix(&a);
        assert_eq!(indices.lindptr, vec![0, 1, 2, 3]);
        assert_eq!(indices.lindices, vec![0, 1, 2]);
        assert_eq!(indices.ldiag_indptr, vec![0, 1, 2]);
    }
    use nalgebra_sparse::csr::CsrMatrix;

    fn create_simple_csr_matrix() -> CsrMatrix<f64> {
        // Simple 3x4 matrix:
        // [1, 0, 2, 0]
        // [0, 3, 0, 4]
        // [5, 0, 6, 0]
        CsrMatrix::try_from_csr_data(
            3,
            4,
            vec![0, 2, 4, 6],
            vec![0, 2, 1, 3, 0, 2],
            vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
        )
        .unwrap()
    }

    fn create_identity_like_csr() -> CsrMatrix<f64> {
        // 3x3 diagonal-ish pattern:
        // [1, 0, 0]
        // [0, 1, 0]
        // [0, 0, 1]
        CsrMatrix::try_from_csr_data(3, 3, vec![0, 1, 2, 3], vec![0, 1, 2], vec![1.0, 1.0, 1.0]).unwrap()
    }

    fn create_dense_csr() -> CsrMatrix<f64> {
        // 2x3 fully dense matrix:
        // [1, 2, 3]
        // [4, 5, 6]
        CsrMatrix::try_from_csr_data(
            2,
            3,
            vec![0, 3, 6],
            vec![0, 1, 2, 0, 1, 2],
            vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
        )
        .unwrap()
    }

    #[test]
    fn test_from_simple_matrix() {
        let a = create_simple_csr_matrix();
        let indices = SparseNormalCholeskyIndices::from_matrix(&a);

        // Check that lindptr has correct length (nrows + 1)
        assert_eq!(indices.lindptr.len(), a.nrows() + 1);

        // Check that ldiag_indptr has correct length (nrows)
        assert_eq!(indices.ldiag_indptr.len(), a.nrows());

        // anorm_indptr should start with 0
        assert_eq!(indices.anorm_indptr[0], 0);

        // ldecomp_indptr should start with 0
        assert_eq!(indices.ldecomp_indptr[0], 0);
    }

    #[test]
    fn test_from_identity_like_matrix() {
        let a = create_identity_like_csr();
        let indices = SparseNormalCholeskyIndices::from_matrix(&a);

        assert_eq!(indices.lindptr.len(), a.nrows() + 1);
        assert_eq!(indices.ldiag_indptr.len(), a.nrows());
        assert_eq!(indices.ltindptr.len(), a.nrows() + 1);
    }

    #[test]
    fn test_from_dense_matrix() {
        let a = create_dense_csr();
        let indices = SparseNormalCholeskyIndices::from_matrix(&a);

        assert_eq!(indices.lindptr.len(), a.nrows() + 1);
        assert_eq!(indices.ldiag_indptr.len(), a.nrows());

        // For dense input, AAT will be dense, so L should have entries
        assert!(!indices.lindices.is_empty());
    }

    #[test]
    fn test_ltmap_length_matches_lindices() {
        let a = create_simple_csr_matrix();
        let indices = SparseNormalCholeskyIndices::from_matrix(&a);

        // ltmap should have same length as lindices
        assert_eq!(indices.ltmap.len(), indices.lindices.len());
    }

    #[test]
    fn test_indptr_consistency() {
        let a = create_simple_csr_matrix();
        let indices = SparseNormalCholeskyIndices::from_matrix(&a);

        // anorm_indptr_i and anorm_indptr_j should have same length
        assert_eq!(indices.anorm_indptr_i.len(), indices.anorm_indptr_j.len());

        // ldecomp_indptr_i and ldecomp_indptr_j should have same length
        assert_eq!(indices.ldecomp_indptr_i.len(), indices.ldecomp_indptr_j.len());
    }
}
