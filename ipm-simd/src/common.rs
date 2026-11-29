use crate::lanes::Lanes;
use nalgebra_sparse::CsrMatrix;

/// A sparse matrix in compressed sparse row form, with a value per lane for each entry.
pub struct Matrix<T> {
    pub indptr: Vec<usize>,
    pub indices: Vec<usize>,
    pub data: Vec<T>,
    pub size: usize,
}

impl<T: Lanes> Matrix<T> {
    pub fn from_sparse_matrix(a: &CsrMatrix<f64>) -> Self {
        let data = a.values().iter().map(|&v| T::splat(v)).collect();
        let indptr = a.row_offsets().to_vec();
        let indices = a.col_indices().to_vec();

        Self {
            indptr,
            indices,
            data,
            size: a.nrows(),
        }
    }

    /// The transpose of this matrix, and the position in the transpose of each of this matrix's
    /// entries.
    pub fn transpose(&self, num_cols: usize) -> (Self, Vec<usize>) {
        // Count the entries in each column, which become the rows of the transpose.
        let mut indptr = vec![0usize; num_cols + 1];
        for &col in &self.indices {
            indptr[col + 1] += 1;
        }
        for col in 0..num_cols {
            indptr[col + 1] += indptr[col];
        }

        // Place each entry; rows are visited in order, so each row of the transpose is sorted.
        let mut next = indptr.clone();
        let mut indices = vec![0usize; self.indices.len()];
        let mut data = vec![T::splat(0.0); self.data.len()];
        let mut map = vec![0usize; self.indices.len()];
        for row in 0..self.size {
            for index in self.indptr[row]..self.indptr[row + 1] {
                let col = self.indices[index];
                let position = next[col];
                next[col] += 1;
                indices[position] = row;
                data[position] = self.data[index];
                map[index] = position;
            }
        }

        let transpose = Self {
            indptr,
            indices,
            data,
            size: num_cols,
        };
        (transpose, map)
    }

    /// The product of one row with `x`.
    #[inline]
    pub fn row_dot(&self, row: usize, x: &[T]) -> T {
        let mut val = T::splat(0.0);
        for index in self.indptr[row]..self.indptr[row + 1] {
            val += self.data[index] * x[self.indices[index]];
        }
        val
    }
}

/// Compute `out = Ax`
pub fn matrix_vector_product<T: Lanes>(matrix: &Matrix<T>, x: &[T], out: &mut [T]) {
    for (row, o) in out.iter_mut().enumerate().take(matrix.size) {
        *o = matrix.row_dot(row, x);
    }
}
