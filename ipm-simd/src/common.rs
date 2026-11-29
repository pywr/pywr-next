use crate::lanes::Lanes;
use std::sync::Arc;

/// A sparse matrix in compressed sparse row form, with a value per lane for each entry.
///
/// The pattern of entries is shared by the solvers for the same matrix structure; the values
/// are each solver's own.
pub struct Matrix<T: Lanes> {
    pub indptr: Arc<[usize]>,
    pub indices: Arc<[usize]>,
    pub data: Vec<T>,
    pub size: usize,
    pub(crate) level: T::Level,
}

impl<T: Lanes> Matrix<T> {
    /// A matrix with the given pattern and every value zero.
    pub fn from_pattern(level: T::Level, indptr: Arc<[usize]>, indices: Arc<[usize]>) -> Self {
        Self {
            size: indptr.len() - 1,
            data: vec![T::splat(level, 0.0); indices.len()],
            indptr,
            indices,
            level,
        }
    }

    /// The product of one row with `x`.
    #[inline(always)]
    pub fn row_dot(&self, row: usize, x: &[T]) -> T {
        let mut val = T::splat(self.level, 0.0);
        for index in self.indptr[row]..self.indptr[row + 1] {
            val += self.data[index] * x[self.indices[index]];
        }
        val
    }
}

/// Compute `out = Ax`
#[inline(always)]
pub fn matrix_vector_product<T: Lanes>(matrix: &Matrix<T>, x: &[T], out: &mut [T]) {
    for (row, o) in out.iter_mut().enumerate().take(matrix.size) {
        *o = matrix.row_dot(row, x);
    }
}
