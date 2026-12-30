from pathlib import Path

import pyarrow as pa


def _restore_name(name):
    """Return the name of an axis or series that was read from an HDF5 file with unpickling disabled.

    Pandas pickles names that are not strings. Most files have an axis without a name, so its pickled `None` is
    recognised here without unpickling it.
    """
    if not isinstance(name, bytes):
        return name
    if name == b"N.":
        return None
    raise ValueError(f"the name {name!r} is pickled")


def _read_hdf(path: str, **kwargs):
    """Read a pandas object from an HDF5 file, without unpickling its contents unless `allow_pickle` is true.

    Unpickling can run arbitrary code, so it must only be allowed for trusted files.
    """
    import pandas as pd

    if kwargs.setdefault("allow_pickle", False):
        return pd.read_hdf(path, **kwargs)

    import tables

    # Earlier versions of PyTables silently ignore `allow_pickle` and always unpickle.
    if not hasattr(tables.parameters, "ALLOW_PICKLE"):
        raise ImportError(
            f"Reading HDF5 files safely requires PyTables 3.12 or later, but {tables.__version__} is installed."
        )

    try:
        obj = pd.read_hdf(path, **kwargs)
        for axis in obj.axes:
            axis.names = [_restore_name(name) for name in axis.names]
        if isinstance(obj, pd.Series):
            obj.name = _restore_name(obj.name)
        return obj
    except (OSError, KeyError):
        # The file or key could not be found or opened.
        raise
    except Exception as e:
        # Pandas fails in various ways when it is given pickled metadata that has not been unpickled.
        raise ValueError(
            f"Could not read `{path}` with unpickling disabled: {e!r}. The file may contain pickled data, which "
            "pandas writes for the table format, text columns and time zones. If you trust the file, set "
            "`allow_pickle` to true in the `kwargs` of the time series."
        ) from e


def load_pandas(path: str, **kwargs) -> pa.RecordBatch:
    """Helper function to load a pandas DataFrame from a file, and then convert it to a pyarrow RecordBatch.

    This function is used by the `load` function of the `PandasTimeSeries` in the Rust extension.
    """
    import pandas as pd

    suffix = Path(path).suffix.lower()
    match suffix:
        case ".csv":
            if "parse_dates" not in kwargs:
                kwargs["parse_dates"] = True
            df = pd.read_csv(path, **kwargs)
        case ".xlsx":
            if "parse_dates" not in kwargs:
                kwargs["parse_dates"] = True
            df = pd.read_excel(path, **kwargs)
        case ".h5":
            df = _read_hdf(path, **kwargs)
        case _:
            raise ValueError(f"Unsupported file format: {suffix}")
    # The index is reset to ensure any time column is at the front of the RecordBatch.
    if not isinstance(df.index, pd.RangeIndex):
        df = df.reset_index()
    return pa.RecordBatch.from_pandas(df)


def load_polars(path: str, **kwargs) -> pa.RecordBatch:
    """Helper function to load a polars DataFrame from a file, and then convert it to a pyarrow RecordBatch.

    This function is used by the `load` function of the `PolarsDataset` in the Rust extension.
    """
    import polars as pl

    suffix = Path(path).suffix.lower()
    match suffix:
        case ".csv":
            if "try_parse_dates" not in kwargs:
                kwargs["try_parse_dates"] = True
            df = pl.read_csv(path, **kwargs)
        case ".parquet":
            df = pl.read_parquet(path, **kwargs)
        case ".json":
            df = pl.read_json(path, **kwargs)
        case _:
            raise ValueError(f"Unsupported file format: {suffix}")

    batches = df.to_arrow().to_batches()
    return pa.concat_batches(batches)
