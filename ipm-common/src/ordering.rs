use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};

/// An order of the rows of a sparse matrix `A` that keeps the Cholesky factor of `A A^T` sparse.
///
/// This is the minimum degree ordering: the rows are eliminated one at a time, each time taking
/// the row with the fewest neighbours in the graph of `A A^T` that remains, where two rows are
/// neighbours if they share a column. Eliminating a row makes its neighbours neighbours of each
/// other, as the factor's fill does. Ties are broken by the lower row index, so the order is
/// deterministic.
///
/// The matrix is given in compressed sparse row form. Returns the rows in the order they should
/// be factorised.
pub fn minimum_degree_order(num_rows: usize, row_offsets: &[usize], col_indices: &[usize]) -> Vec<usize> {
    let num_cols = col_indices.iter().max().map_or(0, |&c| c + 1);

    // The rows with an entry in each column.
    let mut col_rows: Vec<Vec<usize>> = vec![Vec::new(); num_cols];
    for row in 0..num_rows {
        for &col in &col_indices[row_offsets[row]..row_offsets[row + 1]] {
            col_rows[col].push(row);
        }
    }

    let mut neighbours: Vec<HashSet<usize>> = vec![HashSet::new(); num_rows];
    for rows in &col_rows {
        for &a in rows {
            for &b in rows {
                if a != b {
                    neighbours[a].insert(b);
                }
            }
        }
    }

    let mut eliminated = vec![false; num_rows];
    let mut heap: BinaryHeap<(Reverse<usize>, Reverse<usize>)> = neighbours
        .iter()
        .enumerate()
        .map(|(row, n)| (Reverse(n.len()), Reverse(row)))
        .collect();
    let mut order = Vec::with_capacity(num_rows);

    while let Some((Reverse(degree), Reverse(row))) = heap.pop() {
        // Entries are not removed when a degree changes; skip the out-of-date ones.
        if eliminated[row] || degree != neighbours[row].len() {
            continue;
        }
        eliminated[row] = true;
        order.push(row);

        let adjacent: Vec<usize> = neighbours[row].drain().collect();
        for &a in &adjacent {
            neighbours[a].remove(&row);
        }
        for (i, &a) in adjacent.iter().enumerate() {
            for &b in &adjacent[i + 1..] {
                neighbours[a].insert(b);
                neighbours[b].insert(a);
            }
        }
        for &a in &adjacent {
            heap.push((Reverse(neighbours[a].len()), Reverse(a)));
        }
    }

    order
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The number of non-zeros in the lower triangle of the Cholesky factor of `A A^T`, with the
    /// rows taken in the given order.
    fn factor_size(num_rows: usize, row_offsets: &[usize], col_indices: &[usize], order: &[usize]) -> usize {
        let mut position = vec![0; num_rows];
        for (i, &row) in order.iter().enumerate() {
            position[row] = i;
        }
        let num_cols = col_indices.iter().max().map_or(0, |&c| c + 1);
        let mut col_rows: Vec<Vec<usize>> = vec![Vec::new(); num_cols];
        for row in 0..num_rows {
            for &col in &col_indices[row_offsets[row]..row_offsets[row + 1]] {
                col_rows[col].push(position[row]);
            }
        }
        let mut adjacent: Vec<HashSet<usize>> = vec![HashSet::new(); num_rows];
        for rows in &col_rows {
            for &a in rows {
                for &b in rows {
                    if a != b {
                        adjacent[a].insert(b);
                    }
                }
            }
        }
        let mut size = num_rows;
        for k in 0..num_rows {
            let later: Vec<usize> = adjacent[k].iter().copied().filter(|&j| j > k).collect();
            size += later.len();
            for &a in &later {
                for &b in &later {
                    if a != b {
                        adjacent[a].insert(b);
                    }
                }
            }
        }
        size
    }

    /// An arrow: the first row shares a column with every other row, which share nothing else.
    fn arrow(n: usize) -> (usize, Vec<usize>, Vec<usize>) {
        let mut row_offsets = vec![0];
        let mut col_indices = Vec::new();
        col_indices.extend(1..n);
        row_offsets.push(col_indices.len());
        for row in 1..n {
            col_indices.push(row);
            row_offsets.push(col_indices.len());
        }
        (n, row_offsets, col_indices)
    }

    #[test]
    fn order_is_a_permutation() {
        let (n, offsets, cols) = arrow(10);
        let mut order = minimum_degree_order(n, &offsets, &cols);
        order.sort_unstable();
        assert_eq!(order, (0..n).collect::<Vec<_>>());
    }

    #[test]
    fn arrow_is_ordered_without_fill() {
        let (n, offsets, cols) = arrow(10);
        let natural: Vec<usize> = (0..n).collect();
        let order = minimum_degree_order(n, &offsets, &cols);

        // Eliminating the hub first fills in every pair of the others.
        assert_eq!(factor_size(n, &offsets, &cols, &natural), n + (n - 1) * n / 2);
        // Leaving it until no more than one other row is left gives no fill at all.
        assert_eq!(factor_size(n, &offsets, &cols, &order), n + (n - 1));
    }

    #[test]
    fn empty_rows() {
        let order = minimum_degree_order(3, &[0, 0, 0, 0], &[]);
        assert_eq!(order, vec![0, 1, 2]);
    }
}
