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

/// Return dot product of x and y
pub fn dot_product<T: Lanes>(x: &[T], y: &[T]) -> T {
    x.iter().zip(y.iter()).map(|(&a, &b)| a * b).sum()
}

/// The Euclidean norm of `x`.
pub fn vector_norm<T: Lanes>(x: &[T]) -> T {
    x.iter().map(|&a| a * a).sum::<T>().sqrt()
}
