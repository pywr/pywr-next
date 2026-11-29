use nalgebra_sparse::csr::CsrMatrix;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;

/// A batch of linear programs that share one constraint matrix.
///
/// Each program is `maximise c.x` subject to `l <= Ax <= u` and `x >= 0`, where a row may lack
/// either bound. This is used to capture programs from model runs so the kernels can be
/// benchmarked and tested on their own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LpBatch {
    pub name: String,
    pub num_rows: usize,
    pub num_cols: usize,
    /// The constraint matrix in compressed sparse row form.
    pub row_offsets: Vec<usize>,
    pub col_indices: Vec<usize>,
    pub values: Vec<f64>,
    /// The lower bound of each row in each program, or `None` where a row has none. Each entry
    /// has `num_rows` values.
    pub row_lower: Vec<Vec<Option<f64>>>,
    /// The upper bound of each row in each program, or `None` where a row has none. Each entry
    /// has `num_rows` values.
    pub row_upper: Vec<Vec<Option<f64>>>,
    /// The objective coefficients of each program; each entry has `num_cols` values.
    pub c: Vec<Vec<f64>>,
    /// The optimal objective of each program from another solver, where one was used. This is
    /// either empty or has one value per program.
    #[serde(default)]
    pub reference_objective: Vec<f64>,
}

/// The programs of a batch as `Ax <= b` for the first rows and `Ax = b` for the rest.
///
/// This is the form taken by kernels that do not have ranged rows. The rows are reordered so that
/// the inequalities come first.
#[derive(Debug, Clone, PartialEq)]
pub struct InequalityForm {
    pub num_inequality_constraints: usize,
    /// The reordered constraint matrix in compressed sparse row form.
    pub row_offsets: Vec<usize>,
    pub col_indices: Vec<usize>,
    pub values: Vec<f64>,
    /// The right-hand side of each program; each entry has one value per row.
    pub b: Vec<Vec<f64>>,
}

#[derive(Debug)]
pub enum LpBatchError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
}

impl fmt::Display for LpBatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Json(e) => write!(f, "JSON error: {e}"),
            Self::Invalid(msg) => write!(f, "invalid batch of linear programs: {msg}"),
        }
    }
}

impl std::error::Error for LpBatchError {}

impl From<std::io::Error> for LpBatchError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for LpBatchError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

impl LpBatch {
    /// The number of linear programs in the batch.
    pub fn num_lps(&self) -> usize {
        self.c.len()
    }

    /// The constraint matrix.
    pub fn matrix(&self) -> CsrMatrix<f64> {
        CsrMatrix::try_from_csr_data(
            self.num_rows,
            self.num_cols,
            self.row_offsets.clone(),
            self.col_indices.clone(),
            self.values.clone(),
        )
        .expect("The batch does not hold a valid sparse matrix.")
    }

    /// The lower bound of every row of one program, with negative infinity where there is none.
    pub fn lower(&self, lp: usize) -> Vec<f64> {
        self.row_lower[lp]
            .iter()
            .map(|b| b.unwrap_or(f64::NEG_INFINITY))
            .collect()
    }

    /// The upper bound of every row of one program, with infinity where there is none.
    pub fn upper(&self, lp: usize) -> Vec<f64> {
        self.row_upper[lp].iter().map(|b| b.unwrap_or(f64::INFINITY)).collect()
    }

    /// The programs with only upper bounds and equalities, if they can be written that way.
    ///
    /// This needs every row to be the same kind in every program, either `Ax <= u` or `Ax = u`.
    pub fn inequality_form(&self) -> Result<InequalityForm, LpBatchError> {
        let invalid = |msg: String| Err(LpBatchError::Invalid(msg));
        let mut inequalities = Vec::new();
        let mut equalities = Vec::new();

        for row in 0..self.num_rows {
            let mut is_equality = None;

            for lp in 0..self.num_lps() {
                let equality = match (self.row_lower[lp][row], self.row_upper[lp][row]) {
                    (None, Some(_)) => false,
                    (Some(lower), Some(upper)) if lower == upper => true,
                    _ => return invalid(format!("row {row} of program {lp} is not `<=` or `=`")),
                };
                if *is_equality.get_or_insert(equality) != equality {
                    return invalid(format!("row {row} is not the same kind in every program"));
                }
            }

            match is_equality {
                Some(true) => equalities.push(row),
                _ => inequalities.push(row),
            }
        }

        let order: Vec<usize> = inequalities.iter().chain(&equalities).copied().collect();
        let mut row_offsets = vec![0];
        let mut col_indices = Vec::with_capacity(self.col_indices.len());
        let mut values = Vec::with_capacity(self.values.len());
        for &row in &order {
            let range = self.row_offsets[row]..self.row_offsets[row + 1];
            col_indices.extend_from_slice(&self.col_indices[range.clone()]);
            values.extend_from_slice(&self.values[range]);
            row_offsets.push(col_indices.len());
        }

        let b = self
            .row_upper
            .iter()
            .map(|upper| {
                order
                    .iter()
                    .map(|&row| upper[row].expect("Every row has an upper bound."))
                    .collect()
            })
            .collect();

        Ok(InequalityForm {
            num_inequality_constraints: inequalities.len(),
            row_offsets,
            col_indices,
            values,
            b,
        })
    }

    /// Check the dimensions of the batch are consistent.
    pub fn validate(&self) -> Result<(), LpBatchError> {
        let invalid = |msg: String| Err(LpBatchError::Invalid(msg));
        let num_lps = self.num_lps();

        if self.row_lower.len() != num_lps || self.row_upper.len() != num_lps {
            return invalid(format!(
                "{} lower and {} upper bound vectors for {num_lps} programs",
                self.row_lower.len(),
                self.row_upper.len()
            ));
        }
        if !self.reference_objective.is_empty() && self.reference_objective.len() != num_lps {
            return invalid(format!(
                "{} reference objectives for {num_lps} programs",
                self.reference_objective.len()
            ));
        }
        if self
            .row_lower
            .iter()
            .chain(&self.row_upper)
            .any(|b| b.len() != self.num_rows)
        {
            return invalid(format!("every bound vector must have {} values", self.num_rows));
        }
        if self.c.iter().any(|c| c.len() != self.num_cols) {
            return invalid(format!("every `c` vector must have {} values", self.num_cols));
        }
        CsrMatrix::try_from_csr_data(
            self.num_rows,
            self.num_cols,
            self.row_offsets.clone(),
            self.col_indices.clone(),
            self.values.clone(),
        )
        .map_err(|e| LpBatchError::Invalid(format!("constraint matrix: {e}")))?;

        Ok(())
    }

    /// Append the programs of `other`, which must share this batch's constraint matrix.
    pub fn extend(&mut self, other: LpBatch) -> Result<(), LpBatchError> {
        let same_matrix = self.num_rows == other.num_rows
            && self.num_cols == other.num_cols
            && self.row_offsets == other.row_offsets
            && self.col_indices == other.col_indices
            && self.values == other.values;

        if !same_matrix {
            return Err(LpBatchError::Invalid(
                "cannot join batches with different constraint matrices".to_string(),
            ));
        }

        if self.reference_objective.is_empty() != other.reference_objective.is_empty() {
            return Err(LpBatchError::Invalid(
                "cannot join a batch that has reference objectives with one that does not".to_string(),
            ));
        }

        self.row_lower.extend(other.row_lower);
        self.row_upper.extend(other.row_upper);
        self.c.extend(other.c);
        self.reference_objective.extend(other.reference_objective);
        Ok(())
    }

    /// Read a batch from a JSON file.
    pub fn read_json(path: &Path) -> Result<Self, LpBatchError> {
        let batch: Self = serde_json::from_reader(BufReader::new(File::open(path)?))?;
        batch.validate()?;
        Ok(batch)
    }

    /// Write the batch to a JSON file.
    pub fn write_json(&self, path: &Path) -> Result<(), LpBatchError> {
        serde_json::to_writer(BufWriter::new(File::create(path)?), self)?;
        Ok(())
    }

    /// Read every `*.json` batch in a directory, ordered by file name.
    pub fn read_json_dir(dir: &Path) -> Result<Vec<Self>, LpBatchError> {
        let mut paths: Vec<_> = std::fs::read_dir(dir)?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect();
        paths.sort();

        paths.iter().map(|path| Self::read_json(path)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One program with an inequality row then an equality row.
    fn batch() -> LpBatch {
        LpBatch {
            name: "test".to_string(),
            num_rows: 2,
            num_cols: 2,
            row_offsets: vec![0, 1, 3],
            col_indices: vec![0, 0, 1],
            values: vec![1.0, 1.0, -1.0],
            row_lower: vec![vec![None, Some(0.0)]],
            row_upper: vec![vec![Some(5.0), Some(0.0)]],
            c: vec![vec![-1.0, 0.5]],
            reference_objective: vec![],
        }
    }

    #[test]
    fn validate_checks_vector_lengths() {
        let mut lps = batch();
        assert!(lps.validate().is_ok());

        lps.row_upper[0].push(Some(1.0));
        assert!(lps.validate().is_err());
    }

    #[test]
    fn extend_requires_the_same_matrix() {
        let mut lps = batch();
        lps.extend(batch()).unwrap();
        assert_eq!(lps.num_lps(), 2);

        let mut other = batch();
        other.values[0] = 2.0;
        assert!(lps.extend(other).is_err());
    }

    #[test]
    fn bounds_are_infinite_where_absent() {
        let lps = batch();
        assert_eq!(lps.lower(0), vec![f64::NEG_INFINITY, 0.0]);
        assert_eq!(lps.upper(0), vec![5.0, 0.0]);
    }

    #[test]
    fn inequality_form() {
        let form = batch().inequality_form().unwrap();
        assert_eq!(form.num_inequality_constraints, 1);
        assert_eq!(form.b, vec![vec![5.0, 0.0]]);

        // An equality before an inequality is moved after it.
        let mut reordered = batch();
        reordered.row_offsets = vec![0, 2, 3];
        reordered.col_indices = vec![0, 1, 0];
        reordered.values = vec![1.0, -1.0, 1.0];
        reordered.row_lower = vec![vec![Some(0.0), None]];
        reordered.row_upper = vec![vec![Some(0.0), Some(5.0)]];
        let form = reordered.inequality_form().unwrap();
        assert_eq!(form.num_inequality_constraints, 1);
        assert_eq!(form.row_offsets, vec![0, 1, 3]);
        assert_eq!(form.col_indices, vec![0, 0, 1]);
        assert_eq!(form.values, vec![1.0, 1.0, -1.0]);
        assert_eq!(form.b, vec![vec![5.0, 0.0]]);

        // A row with two different bounds cannot be written as `<=` or `=`.
        let mut ranged = batch();
        ranged.row_lower[0][0] = Some(1.0);
        assert!(ranged.inequality_form().is_err());

        // Nor can a row with only a lower bound.
        let mut lower_only = batch();
        lower_only.row_lower[0][0] = Some(1.0);
        lower_only.row_upper[0][0] = None;
        assert!(lower_only.inequality_form().is_err());
    }

    #[test]
    fn json_round_trip() {
        let lps = batch();
        let path = std::env::temp_dir().join(format!("ipm-common-lp-batch-{}.json", std::process::id()));
        lps.write_json(&path).unwrap();
        let read = LpBatch::read_json(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read, lps);
    }
}
