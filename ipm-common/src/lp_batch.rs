use nalgebra_sparse::csr::CsrMatrix;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;

/// A batch of linear programs that share one constraint matrix.
///
/// The programs are in the form the interior point kernels take: the first
/// `num_inequality_constraints` rows are `Ax <= b`, the remaining rows are `Ax = b`, and all
/// columns are non-negative. The objective `c.x` is maximised. This is used to capture
/// programs from model runs so the kernels can be benchmarked and tested on their own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LpBatch {
    pub name: String,
    pub num_rows: usize,
    pub num_cols: usize,
    pub num_inequality_constraints: usize,
    /// The constraint matrix in compressed sparse row form.
    pub row_offsets: Vec<usize>,
    pub col_indices: Vec<usize>,
    pub values: Vec<f64>,
    /// The right-hand side of each program; each entry has `num_rows` values.
    pub b: Vec<Vec<f64>>,
    /// The objective coefficients of each program; each entry has `num_cols` values.
    pub c: Vec<Vec<f64>>,
    /// The optimal objective of each program from another solver, where one was used. This is
    /// either empty or has one value per program.
    #[serde(default)]
    pub reference_objective: Vec<f64>,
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
        self.b.len()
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

    /// Check the dimensions of the batch are consistent.
    pub fn validate(&self) -> Result<(), LpBatchError> {
        let invalid = |msg: String| Err(LpBatchError::Invalid(msg));

        if self.b.len() != self.c.len() {
            return invalid(format!("{} `b` vectors but {} `c` vectors", self.b.len(), self.c.len()));
        }
        if self.num_inequality_constraints > self.num_rows {
            return invalid("more inequality constraints than rows".to_string());
        }
        if !self.reference_objective.is_empty() && self.reference_objective.len() != self.b.len() {
            return invalid(format!(
                "{} reference objectives for {} programs",
                self.reference_objective.len(),
                self.b.len()
            ));
        }
        if self.b.iter().any(|b| b.len() != self.num_rows) {
            return invalid(format!("every `b` vector must have {} values", self.num_rows));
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
            && self.num_inequality_constraints == other.num_inequality_constraints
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

        self.b.extend(other.b);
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

    fn batch() -> LpBatch {
        LpBatch {
            name: "test".to_string(),
            num_rows: 2,
            num_cols: 2,
            num_inequality_constraints: 1,
            row_offsets: vec![0, 1, 3],
            col_indices: vec![0, 0, 1],
            values: vec![1.0, 1.0, -1.0],
            b: vec![vec![5.0, 0.0]],
            c: vec![vec![-1.0, 0.5]],
            reference_objective: vec![],
        }
    }

    #[test]
    fn validate_checks_vector_lengths() {
        let mut lps = batch();
        assert!(lps.validate().is_ok());

        lps.b[0].push(1.0);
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
    fn json_round_trip() {
        let lps = batch();
        let path = std::env::temp_dir().join(format!("ipm-common-lp-batch-{}.json", std::process::id()));
        lps.write_json(&path).unwrap();
        let read = LpBatch::read_json(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read, lps);
    }
}
