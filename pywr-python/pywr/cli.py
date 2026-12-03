import logging
from pathlib import Path

import click

from . import run_from_path

# Loggers to show. Records logged in Rust arrive under loggers named after the
# Rust crate (e.g. `pywr_core.network`), which are not children of `pywr`.
LOGGER_NAMES = ("pywr", "pywr_core", "pywr_schema", "pywr_runner_service")


def configure_logging():
    ch = logging.StreamHandler()
    formatter = logging.Formatter(
        "%(asctime)s - %(name)s - %(levelname)s - %(message)s"
    )
    ch.setFormatter(formatter)

    for name in LOGGER_NAMES:
        logger = logging.getLogger(name)
        logger.setLevel(logging.INFO)
        logger.addHandler(ch)


@click.group()
def cli():
    configure_logging()


@cli.command()
@click.argument("path", type=click.Path(exists=True, file_okay=True))
@click.option(
    "-s", "--solver", type=click.Choice(["clp", "highs", "cbc"]), default="clp"
)
@click.option(
    "-d", "--data-path", type=click.Path(exists=True, dir_okay=True), default=None
)
@click.option(
    "-o", "--output-path", type=click.Path(exists=True, dir_okay=True), default=None
)
@click.option(
    "--component-timings",
    is_flag=True,
    default=False,
    help="Collect and report the time spent in each component. This slows the run down.",
)
def run(
    path: str,
    solver: str,
    data_path: str | None,
    output_path: str | None,
    component_timings: bool,
):
    data_path = Path(data_path) if data_path is not None else None
    output_path = Path(output_path) if output_path is not None else None

    run_from_path(
        Path(path),
        solver=solver,
        data_path=data_path,
        output_path=output_path,
        component_timings=component_timings,
    )


@cli.command()
@click.option(
    "--socket-name",
    type=str,
    default="pywr-runner",
    help="Socket name for the runner service",
)
def runner_service(socket_name: str):
    from ._pywr import run_server

    logger = logging.getLogger("pywr")
    logger.info(f"Starting runner service on socket: {socket_name}")

    run_server(socket_name)


def start_cli():
    cli()
