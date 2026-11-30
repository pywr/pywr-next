use crate::{CholeskyPattern, minimum_degree_order};
use nalgebra_sparse::CsrMatrix;
use std::sync::Arc;

/// The structure of a constraint matrix, and of the Cholesky factor of its normal matrix.
///
/// Finding the structure is most of the work of setting up a solver, and depends only on where
/// the matrix's entries are, not on their values. Solvers for programs whose matrices have the
/// same entries can share one structure.
///
/// The rows are factorised in the minimum degree order, which keeps the factor sparse. This is
/// internal to the solver: bounds and matrix values are given in the order of the matrix as it
/// was given here.
pub struct MatrixStructure {
    num_cols: usize,
    /// The row of the given matrix at each position of the reordered matrix.
    pub row_order: Vec<usize>,
    /// The position in the reordered matrix of each entry of the given matrix.
    pub entry_order: Vec<usize>,
    /// The pattern of the reordered matrix, `A`.
    pub a_indptr: Arc<[usize]>,
    pub a_indices: Arc<[usize]>,
    /// The pattern of `A^T`, the position in it of each entry of `A`, and the entry of `A` at each
    /// of its positions.
    pub at_indptr: Arc<[usize]>,
    pub at_indices: Arc<[usize]>,
    pub at_map: Vec<usize>,
    pub at_source: Vec<usize>,
    /// The pattern of the Cholesky factor of `A D A^T`.
    pub factor: CholeskyPattern,
}

impl MatrixStructure {
    /// Find the structure of the matrix whose entries are given in compressed sparse row form.
    ///
    /// # Panics
    ///
    /// If the pattern is not a valid compressed sparse row matrix of the given size, with the
    /// columns of each row in increasing order.
    pub fn new(num_rows: usize, num_cols: usize, row_offsets: &[usize], col_indices: &[usize]) -> Self {
        assert_eq!(
            row_offsets.len(),
            num_rows + 1,
            "One row offset is needed for each row, and one more."
        );
        let num_entries = col_indices.len();

        let row_order = minimum_degree_order(num_rows, row_offsets, col_indices);
        let mut entry_order = vec![0; num_entries];
        let mut a_indptr = Vec::with_capacity(num_rows + 1);
        let mut a_indices = Vec::with_capacity(num_entries);
        a_indptr.push(0);
        for &row in &row_order {
            for index in row_offsets[row]..row_offsets[row + 1] {
                entry_order[index] = a_indices.len();
                a_indices.push(col_indices[index]);
            }
            a_indptr.push(a_indices.len());
        }

        let a = CsrMatrix::try_from_csr_data(num_rows, num_cols, a_indptr, a_indices, vec![0.0; num_entries])
            .expect("The pattern is not a valid compressed sparse row matrix.");
        let factor = CholeskyPattern::from_matrix(&a);

        // The transpose's rows are the columns; visiting the rows in order sorts each of them.
        let mut at_indptr = vec![0usize; num_cols + 1];
        for &col in a.col_indices() {
            at_indptr[col + 1] += 1;
        }
        for col in 0..num_cols {
            at_indptr[col + 1] += at_indptr[col];
        }
        let mut next = at_indptr.clone();
        let mut at_indices = vec![0; num_entries];
        let mut at_map = vec![0; num_entries];
        for row in 0..num_rows {
            let (start, end) = (a.row_offsets()[row], a.row_offsets()[row + 1]);
            for (position, &col) in at_map[start..end].iter_mut().zip(&a.col_indices()[start..end]) {
                at_indices[next[col]] = row;
                *position = next[col];
                next[col] += 1;
            }
        }

        let (a_indptr, a_indices, _) = a.disassemble();
        let mut at_source = vec![0; num_entries];
        for (index, &position) in at_map.iter().enumerate() {
            at_source[position] = index;
        }

        Self {
            num_cols,
            row_order,
            entry_order,
            a_indptr: a_indptr.into(),
            a_indices: a_indices.into(),
            at_indptr: at_indptr.into(),
            at_indices: at_indices.into(),
            at_map,
            at_source,
            factor,
        }
    }

    pub fn num_rows(&self) -> usize {
        self.row_order.len()
    }

    pub fn num_cols(&self) -> usize {
        self.num_cols
    }

    /// The number of entries in the matrix.
    pub fn num_entries(&self) -> usize {
        self.entry_order.len()
    }

    /// The number of entries in the Cholesky factor of the normal matrix.
    pub fn factor_len(&self) -> usize {
        self.factor.len()
    }
}
