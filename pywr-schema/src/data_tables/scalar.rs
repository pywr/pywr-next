use crate::FileProvider;
use crate::data_tables::TableError;
use std::collections::HashMap;
use std::io::BufReader;
use std::path::Path;
use std::str::FromStr;

/// A value in a table.
#[derive(Debug, Copy, Clone, PartialEq)]
pub enum TableScalarValue {
    Float(f64),
    Int(i64),
}

impl TableScalarValue {
    /// Convert the value to f64.
    pub fn as_f64(&self) -> f64 {
        match self {
            TableScalarValue::Float(v) => *v,
            TableScalarValue::Int(v) => *v as f64,
        }
    }

    /// Try to convert the value to u64, returning None if it is not possible.
    pub fn try_as_u64(&self) -> Option<u64> {
        match self {
            TableScalarValue::Float(v) => {
                if *v >= 0.0 && v.fract() == 0.0 {
                    Some(*v as u64)
                } else {
                    None
                }
            }
            TableScalarValue::Int(v) => {
                if *v >= 0 {
                    Some(*v as u64)
                } else {
                    None
                }
            }
        }
    }
}

impl FromStr for TableScalarValue {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Ok(v) = s.parse::<f64>() {
            Ok(TableScalarValue::Float(v))
        } else if let Ok(v) = s.parse::<i64>() {
            Ok(TableScalarValue::Int(v))
        } else {
            Err(())
        }
    }
}

/// A simple table with N strings for a key to scalar values.
pub struct ScalarTable<const N: usize> {
    values: HashMap<[String; N], TableScalarValue>,
}

impl<const N: usize> ScalarTable<N> {
    fn get_scalar(&self, key: &[&str]) -> Result<TableScalarValue, TableError> {
        if key.len() == N {
            // SAFETY: Length checked above.
            let k: [String; N] = key
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            self.values.get(&k).ok_or(TableError::EntryNotFound).copied()
        } else {
            Err(TableError::WrongKeySize(N, key.len()))
        }
    }
}

pub enum LoadedScalarTable {
    One(ScalarTable<1>),
    Two(ScalarTable<2>),
    Three(ScalarTable<3>),
    Four(ScalarTable<4>),
}

impl LoadedScalarTable {
    pub fn get_scalar(&self, key: &[&str]) -> Result<TableScalarValue, TableError> {
        match self {
            LoadedScalarTable::One(tbl) => tbl.get_scalar(key),
            LoadedScalarTable::Two(tbl) => tbl.get_scalar(key),
            LoadedScalarTable::Three(tbl) => tbl.get_scalar(key),
            LoadedScalarTable::Four(tbl) => tbl.get_scalar(key),
        }
    }

    /// Load a CSV file whose first `key_size` columns hold the row keys.
    pub fn from_csv_row(
        files: &dyn FileProvider,
        path: &Path,
        key_size: usize,
    ) -> Result<LoadedScalarTable, TableError> {
        match key_size {
            1 => Ok(LoadedScalarTable::One(load_csv_rows_scalar_table(files, path)?)),
            2 => Ok(LoadedScalarTable::Two(load_csv_rows_scalar_table(files, path)?)),
            3 => Ok(LoadedScalarTable::Three(load_csv_rows_scalar_table(files, path)?)),
            4 => Ok(LoadedScalarTable::Four(load_csv_rows_scalar_table(files, path)?)),
            _ => Err(TableError::FormatNotSupported(
                "CSV row scalar table with more than four index columns is not supported.".to_string(),
            )),
        }
    }

    /// Load a CSV file whose first `key_size` header rows hold the column keys.
    pub fn from_csv_col(
        files: &dyn FileProvider,
        path: &Path,
        key_size: usize,
    ) -> Result<LoadedScalarTable, TableError> {
        match key_size {
            1 => Ok(LoadedScalarTable::One(load_csv_cols_scalar_table(files, path)?)),
            2 => Ok(LoadedScalarTable::Two(load_csv_cols_scalar_table(files, path)?)),
            3 => Ok(LoadedScalarTable::Three(load_csv_cols_scalar_table(files, path)?)),
            4 => Ok(LoadedScalarTable::Four(load_csv_cols_scalar_table(files, path)?)),
            _ => Err(TableError::FormatNotSupported(
                "CSV column scalar table with more than four index rows is not supported.".to_string(),
            )),
        }
    }

    pub fn from_csv_row_col(
        files: &dyn FileProvider,
        path: &Path,
        rows: usize,
        cols: usize,
    ) -> Result<LoadedScalarTable, TableError> {
        match (rows, cols) {
            (1, 1) => Ok(LoadedScalarTable::Two(load_csv_row_col_scalar_table::<1, 1, _>(
                files, path,
            )?)),
            (1, 2) => Ok(LoadedScalarTable::Three(load_csv_row_col_scalar_table::<1, 2, _>(
                files, path,
            )?)),
            (2, 1) => Ok(LoadedScalarTable::Three(load_csv_row_col_scalar_table::<2, 1, _>(
                files, path,
            )?)),
            (2, 2) => Ok(LoadedScalarTable::Four(load_csv_row_col_scalar_table::<2, 2, _>(
                files, path,
            )?)),
            _ => Err(TableError::FormatNotSupported(
                "CSV row/column scalar table with more than two row or columns is not supported.".to_string(),
            )),
        }
    }
}

/// Load a CSV file with a look-up for rows & columns.
///
/// The CSV file should have a header row(s) with the column names, and first column(s)
/// with the row names. The rest of the cells should be scalar values.
fn load_csv_row_col_scalar_table<const R: usize, const C: usize, const N: usize>(
    files: &dyn FileProvider,
    path: &Path,
) -> Result<ScalarTable<N>, TableError> {
    // Ensure R + C == N; checked at compile time for each instantiation.
    const { assert!(R + C == N, "R + C must equal N") };

    let file = files.open(path).map_err(|source| TableError::IO {
        path: path.to_path_buf(),
        source,
    })?;
    let buf_reader = BufReader::new(file);
    let mut rdr = csv::Reader::from_reader(buf_reader);

    // Read the column headers
    // Skip the first C columns which are for the row keys
    // Each header is a vector of strings, one for each row header
    let headers = rdr.headers().map_err(|source| TableError::Csv {
        path: path.to_path_buf(),
        source,
    })?;
    // An empty file has no header row at all.
    let file_is_empty = headers.is_empty();
    let mut col_headers: Vec<Vec<String>> = headers
        .iter()
        .skip(C)
        .map(|s| {
            let mut h = Vec::with_capacity(R);
            h.push(s.to_string());
            h
        })
        .collect();

    let mut records = rdr.records();

    // Read the next R-1 header rows
    for r in 1..R {
        match records.next() {
            Some(Ok(record)) => {
                for (i, header) in record.iter().skip(C).enumerate() {
                    col_headers[i].push(header.to_string());
                }
            }
            Some(Err(source)) => {
                return Err(TableError::Csv {
                    path: path.to_path_buf(),
                    source,
                });
            }
            None => {
                return Err(TableError::NotEnoughHeaderRows {
                    path: path.to_path_buf(),
                    found: if file_is_empty { 0 } else { r },
                    expected: R,
                });
            }
        }
    }

    struct Row {
        key: Vec<String>,
        values: Vec<Option<TableScalarValue>>,
    }

    let rows: Vec<Row> = records
        .map(|result| {
            // The iterator yields Result<StringRecord, Error>, so we check the
            // error here.
            let record = result.map_err(|source| TableError::Csv {
                path: path.to_path_buf(),
                source,
            })?;

            let key: Vec<_> = (0..C)
                .map(|i| Ok(record.get(i).ok_or(TableError::KeyParse)?.to_string()))
                .collect::<Result<Vec<_>, TableError>>()?;

            let values: Vec<Option<TableScalarValue>> = record
                .iter()
                .skip(C)
                .map(|v| TableScalarValue::from_str(v).ok())
                .collect();

            Ok(Row { key, values })
        })
        .collect::<Result<Vec<_>, TableError>>()?;

    // Turn this into a look-up table with key (row, column)
    let mut values: HashMap<[String; N], TableScalarValue> = HashMap::new();

    for row in &rows {
        for (col, value) in col_headers.iter().zip(&row.values) {
            if let Some(v) = value {
                // SAFETY: We have already checked that R + C == N
                let key: [String; N] = row
                    .key
                    .iter()
                    .cloned()
                    .chain(col.iter().cloned())
                    .collect::<Vec<_>>()
                    .try_into()
                    .unwrap();

                values.insert(key, *v);
            }
        }
    }

    Ok(ScalarTable { values })
}

/// Load a CSV file with a row-based index of size `N`.
fn load_csv_rows_scalar_table<const N: usize>(
    files: &dyn FileProvider,
    path: &Path,
) -> Result<ScalarTable<N>, TableError> {
    let file = files.open(path).map_err(|source| TableError::IO {
        path: path.to_path_buf(),
        source,
    })?;
    let buf_reader = BufReader::new(file);
    let mut rdr = csv::Reader::from_reader(buf_reader);

    let values: HashMap<[String; N], Option<TableScalarValue>> = rdr
        .records()
        .map(|result| {
            // The iterator yields Result<StringRecord, Error>, so we check the
            // error here.
            let record = result.map_err(|source| TableError::Csv {
                path: path.to_path_buf(),
                source,
            })?;

            let key: [String; N] = (0..N)
                .map(|i| Ok(record.get(i).ok_or(TableError::KeyParse)?.to_string()))
                .collect::<Result<Vec<_>, TableError>>()?
                .try_into()
                .unwrap();

            let values: Vec<_> = record
                .iter()
                .skip(N)
                .map(|v| TableScalarValue::from_str(v).ok())
                .collect();

            match values.as_slice() {
                [value] => Ok((key, *value)),
                [] => Err(TableError::TooFewColumns {
                    found: N,
                    expected: 1 + N,
                }),
                _ => Err(TableError::TooManyColumns {
                    found: values.len() + N,
                    expected: 1 + N,
                }),
            }
        })
        .collect::<Result<_, TableError>>()?;

    // Remove None values
    let values: HashMap<[String; N], TableScalarValue> =
        values.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))).collect();

    Ok(ScalarTable { values })
}

/// Load a CSV file with a look-up for columns.
///
/// The CSV file should have a header row(s) with the column names.
/// The rest of the cells should be scalar values.
fn load_csv_cols_scalar_table<const N: usize>(
    files: &dyn FileProvider,
    path: &Path,
) -> Result<ScalarTable<N>, TableError> {
    let file = files.open(path).map_err(|source| TableError::IO {
        path: path.to_path_buf(),
        source,
    })?;
    let buf_reader = BufReader::new(file);
    let mut rdr = csv::Reader::from_reader(buf_reader);

    // Read the column headers
    // Skip the first R columns which are for the row keys
    // Each header is a vector of strings, one for each row header
    let mut col_headers: Vec<Vec<String>> = rdr
        .headers()
        .map_err(|source| TableError::Csv {
            path: path.to_path_buf(),
            source,
        })?
        .iter()
        .map(|s| {
            let mut h = Vec::with_capacity(N);
            h.push(s.to_string());
            h
        })
        .collect();

    let mut records = rdr.records();

    // Read the next N-1 header rows
    for r in 1..N {
        match records.next() {
            Some(Ok(record)) => {
                for (i, header) in record.iter().enumerate() {
                    col_headers[i].push(header.to_string());
                }
            }
            Some(Err(source)) => {
                return Err(TableError::Csv {
                    path: path.to_path_buf(),
                    source,
                });
            }
            None => {
                return Err(TableError::NotEnoughHeaderRows {
                    path: path.to_path_buf(),
                    // An empty file has no header row at all.
                    found: if col_headers.is_empty() { 0 } else { r },
                    expected: N,
                });
            }
        }
    }

    let rows: Vec<_> = records
        .map(|result| {
            // The iterator yields Result<StringRecord, Error>, so we check the
            // error here.
            let record = result.map_err(|source| TableError::Csv {
                path: path.to_path_buf(),
                source,
            })?;

            let values: Vec<Option<TableScalarValue>> =
                record.iter().map(|v| TableScalarValue::from_str(v).ok()).collect();

            Ok(values)
        })
        .collect::<Result<Vec<_>, TableError>>()?;

    let row = match rows.as_slice() {
        [row] => row,
        [] => {
            return Err(TableError::TooFewRows {
                // An empty file has no header row at all.
                found: if col_headers.is_empty() { 0 } else { N },
                expected: 1 + N,
            });
        }
        _ => {
            return Err(TableError::TooManyRows {
                found: rows.len() + N,
                expected: 1 + N,
            });
        }
    };

    // Turn this into a look-up table with key (row, column)
    let mut values: HashMap<[String; N], TableScalarValue> = HashMap::new();

    for (col, value) in col_headers.iter().zip(row) {
        if let Some(v) = value {
            // SAFETY: We have already checked ensured that the number of header rows is N
            let key: [String; N] = col.to_vec().try_into().unwrap();

            values.insert(key, *v);
        }
    }

    Ok(ScalarTable { values })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FileSystem;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    #[deny(clippy::approx_constant)]
    fn test_table_scalar_value_parsing() {
        assert_eq!(TableScalarValue::from_str("42"), Ok(TableScalarValue::Float(42.0)));
        assert_eq!(TableScalarValue::from_str("-7"), Ok(TableScalarValue::Float(-7.0)));
        assert_eq!(TableScalarValue::from_str("2.6"), Ok(TableScalarValue::Float(2.6)));
        assert!(TableScalarValue::from_str("not_a_number").is_err());
    }

    #[test]
    fn test_load_csv_row_scalar_table_one() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "key,value").unwrap();
        writeln!(file, "A,1.0").unwrap();
        writeln!(file, "B,2.0").unwrap();
        let path = file.path();
        let table: ScalarTable<1> = load_csv_rows_scalar_table(&FileSystem, path).unwrap();
        assert_eq!(table.get_scalar(&["A"]).unwrap().as_f64(), 1.0);
        assert_eq!(table.get_scalar(&["B"]).unwrap().as_f64(), 2.0);
        assert!(table.get_scalar(&["C"]).is_err());
    }

    #[test]
    fn test_load_csv_row2_scalar_table_one() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "key1,key2,value").unwrap();
        writeln!(file, "A,X,10.0").unwrap();
        writeln!(file, "B,Y,20.0").unwrap();
        let path = file.path();
        let table: ScalarTable<2> = load_csv_rows_scalar_table(&FileSystem, path).unwrap();
        assert_eq!(table.get_scalar(&["A", "X"]).unwrap().as_f64(), 10.0);
        assert_eq!(table.get_scalar(&["B", "Y"]).unwrap().as_f64(), 20.0);
        assert!(table.get_scalar(&["C", "Z"]).is_err());
    }

    #[test]
    fn test_load_csv_col_scalar_table_one() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "A,B").unwrap();
        writeln!(file, "1.0,2.0").unwrap();
        let path = file.path();
        let table: ScalarTable<1> = load_csv_cols_scalar_table(&FileSystem, path).unwrap();
        assert_eq!(table.get_scalar(&["A"]).unwrap().as_f64(), 1.0);
        assert_eq!(table.get_scalar(&["B"]).unwrap().as_f64(), 2.0);
        assert!(table.get_scalar(&["C"]).is_err());
    }

    #[test]
    fn test_load_csv_col2_scalar_table_one() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "A,B").unwrap();
        writeln!(file, "X,Y").unwrap();
        writeln!(file, "10.0,20.0").unwrap();
        let path = file.path();
        let table: ScalarTable<2> = load_csv_cols_scalar_table(&FileSystem, path).unwrap();
        assert_eq!(table.get_scalar(&["A", "X"]).unwrap().as_f64(), 10.0);
        assert_eq!(table.get_scalar(&["B", "Y"]).unwrap().as_f64(), 20.0);
        assert!(table.get_scalar(&["C", "Z"]).is_err());
    }

    #[test]
    fn test_load_csv_row_col_scalar_table_one() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "key,col1,col2").unwrap();
        writeln!(file, "A,1.0,2.0").unwrap();
        writeln!(file, "B,3.0,4.0").unwrap();
        let path = file.path();
        let table = load_csv_row_col_scalar_table::<1, 1, 2>(&FileSystem, path).unwrap();
        assert_eq!(table.get_scalar(&["A", "col1"]).unwrap().as_f64(), 1.0);
        assert_eq!(table.get_scalar(&["A", "col2"]).unwrap().as_f64(), 2.0);
        assert_eq!(table.get_scalar(&["B", "col1"]).unwrap().as_f64(), 3.0);
        assert_eq!(table.get_scalar(&["B", "col2"]).unwrap().as_f64(), 4.0);
        assert!(table.get_scalar(&["C", "col1"]).is_err());
    }

    #[test]
    fn test_load_csv_row2_col2_scalar_table_one() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "key1,key2,col1,col2").unwrap();
        writeln!(file, "key1,key2,A,A").unwrap();
        writeln!(file, "X,A,1.0,2.0").unwrap();
        writeln!(file, "X,B,3.0,4.0").unwrap();
        let path = file.path();
        let table = load_csv_row_col_scalar_table::<2, 2, 4>(&FileSystem, path).unwrap();
        assert_eq!(table.get_scalar(&["X", "A", "col1", "A"]).unwrap().as_f64(), 1.0);
        assert_eq!(table.get_scalar(&["X", "A", "col2", "A"]).unwrap().as_f64(), 2.0);
        assert_eq!(table.get_scalar(&["X", "B", "col1", "A"]).unwrap().as_f64(), 3.0);
        assert_eq!(table.get_scalar(&["X", "B", "col2", "A"]).unwrap().as_f64(), 4.0);
        assert!(table.get_scalar(&["Y", "C", "col1", "B"]).is_err());
    }

    #[test]
    fn test_load_csv_row2_col_scalar_table_one() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "key1,col1,col2").unwrap();
        writeln!(file, "key1,A,A").unwrap();
        writeln!(file, "X,1.0,2.0").unwrap();
        writeln!(file, "Y,3.0,4.0").unwrap();
        let path = file.path();
        let table = load_csv_row_col_scalar_table::<2, 1, 3>(&FileSystem, path).unwrap();
        assert_eq!(table.get_scalar(&["X", "col1", "A"]).unwrap().as_f64(), 1.0);
        assert_eq!(table.get_scalar(&["X", "col2", "A"]).unwrap().as_f64(), 2.0);
        assert_eq!(table.get_scalar(&["Y", "col1", "A"]).unwrap().as_f64(), 3.0);
        assert_eq!(table.get_scalar(&["Y", "col2", "A"]).unwrap().as_f64(), 4.0);
        assert!(table.get_scalar(&["Y", "col1", "B"]).is_err());
    }

    #[test]
    fn test_load_csv_row_scalar_table_missing_values() {
        // Only enough columns for the index; no value column.
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "key").unwrap();
        writeln!(file, "A").unwrap();
        let result = load_csv_rows_scalar_table::<1>(&FileSystem, file.path());
        assert!(matches!(
            result,
            Err(TableError::TooFewColumns { found: 1, expected: 2 })
        ));

        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "key1,key2").unwrap();
        writeln!(file, "A,X").unwrap();
        let result = load_csv_rows_scalar_table::<2>(&FileSystem, file.path());
        assert!(matches!(
            result,
            Err(TableError::TooFewColumns { found: 2, expected: 3 })
        ));
    }

    #[test]
    fn test_load_csv_col_scalar_table_missing_values() {
        // Only enough rows for the index; no value row.
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "A,B").unwrap();
        let result = load_csv_cols_scalar_table::<1>(&FileSystem, file.path());
        assert!(matches!(result, Err(TableError::TooFewRows { found: 1, expected: 2 })));

        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "A,B").unwrap();
        writeln!(file, "X,Y").unwrap();
        let result = load_csv_cols_scalar_table::<2>(&FileSystem, file.path());
        assert!(matches!(result, Err(TableError::TooFewRows { found: 2, expected: 3 })));

        // Completely empty file.
        let file = NamedTempFile::new().unwrap();
        let result = load_csv_cols_scalar_table::<1>(&FileSystem, file.path());
        assert!(matches!(result, Err(TableError::TooFewRows { found: 0, expected: 2 })));
    }

    #[test]
    fn test_load_csv_col_scalar_table_not_enough_header_rows() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "A,B").unwrap();
        let result = load_csv_cols_scalar_table::<2>(&FileSystem, file.path());
        assert!(matches!(
            result,
            Err(TableError::NotEnoughHeaderRows {
                found: 1,
                expected: 2,
                ..
            })
        ));

        // Completely empty file.
        let file = NamedTempFile::new().unwrap();
        let result = load_csv_cols_scalar_table::<2>(&FileSystem, file.path());
        assert!(matches!(
            result,
            Err(TableError::NotEnoughHeaderRows {
                found: 0,
                expected: 2,
                ..
            })
        ));
    }

    #[test]
    fn test_load_csv_row_col_scalar_table_not_enough_header_rows() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "key,A,B").unwrap();
        let result = load_csv_row_col_scalar_table::<2, 1, 3>(&FileSystem, file.path());
        assert!(matches!(
            result,
            Err(TableError::NotEnoughHeaderRows {
                found: 1,
                expected: 2,
                ..
            })
        ));

        // A header row with only the row key columns is not an empty file.
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "key").unwrap();
        let result = load_csv_row_col_scalar_table::<2, 1, 3>(&FileSystem, file.path());
        assert!(matches!(
            result,
            Err(TableError::NotEnoughHeaderRows {
                found: 1,
                expected: 2,
                ..
            })
        ));

        // Completely empty file.
        let file = NamedTempFile::new().unwrap();
        let result = load_csv_row_col_scalar_table::<2, 1, 3>(&FileSystem, file.path());
        assert!(matches!(
            result,
            Err(TableError::NotEnoughHeaderRows {
                found: 0,
                expected: 2,
                ..
            })
        ));
    }

    #[test]
    fn test_wrong_key_size() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "key,value").unwrap();
        writeln!(file, "A,1.0").unwrap();
        let path = file.path();
        let table: ScalarTable<1> = load_csv_rows_scalar_table(&FileSystem, path).unwrap();
        // Should error if key size is wrong
        assert!(matches!(
            table.get_scalar(&["A", "extra"]),
            Err(TableError::WrongKeySize(1, 2))
        ));
    }

    #[test]
    fn test_from_csv_row_key_sizes() {
        for n in 1..=4 {
            let headers: Vec<String> = (1..=n).map(|i| format!("key{i}")).collect();
            let keys: Vec<String> = (1..=n).map(|i| format!("k{i}")).collect();
            let key: Vec<&str> = keys.iter().map(String::as_str).collect();
            let mut file = NamedTempFile::new().unwrap();
            writeln!(file, "{},value", headers.join(",")).unwrap();
            writeln!(file, "{},1.5", keys.join(",")).unwrap();
            let table = LoadedScalarTable::from_csv_row(&FileSystem, file.path(), n).unwrap();
            assert_eq!(table.get_scalar(&key).unwrap().as_f64(), 1.5);
            assert!(matches!(table.get_scalar(&key[1..]), Err(TableError::WrongKeySize(e, _)) if e == n));
        }
        assert!(matches!(
            LoadedScalarTable::from_csv_row(&FileSystem, Path::new("unused.csv"), 5),
            Err(TableError::FormatNotSupported(_))
        ));
    }

    #[test]
    fn test_from_csv_col_key_sizes() {
        for n in 1..=4 {
            let keys: Vec<String> = (1..=n).map(|i| format!("b{i}")).collect();
            let key: Vec<&str> = keys.iter().map(String::as_str).collect();
            let mut file = NamedTempFile::new().unwrap();
            for i in 1..=n {
                writeln!(file, "a{i},b{i}").unwrap();
            }
            writeln!(file, "1.5,2.5").unwrap();
            let table = LoadedScalarTable::from_csv_col(&FileSystem, file.path(), n).unwrap();
            assert_eq!(table.get_scalar(&key).unwrap().as_f64(), 2.5);
            assert!(matches!(table.get_scalar(&key[1..]), Err(TableError::WrongKeySize(e, _)) if e == n));
        }
        assert!(matches!(
            LoadedScalarTable::from_csv_col(&FileSystem, Path::new("unused.csv"), 5),
            Err(TableError::FormatNotSupported(_))
        ));
    }
}
