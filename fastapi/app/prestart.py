"""
Prestart script: run migrations and initialize data.
Called on application startup before serving requests.
"""

import sys
from pathlib import Path

from alembic import command
from alembic.config import Config
from loguru import logger

from app.core.config import settings


def is_frozen() -> bool:
    """Check if running in PyInstaller bundle."""
    return getattr(sys, "frozen", False)


def run_migrations() -> None:
    """Run Alembic migrations to head in both development and frozen builds."""
    # Ensure data directory exists
    settings.DATA_DIR.mkdir(parents=True, exist_ok=True)

    logger.info("Running database migrations{}...", " (frozen)" if is_frozen() else "")

    # Find alembic.ini relative to this file
    # app/prestart.py -> app/ -> fastapi/ -> alembic.ini
    app_dir = Path(__file__).parent
    fastapi_dir = app_dir.parent
    candidates = [
        (fastapi_dir / "alembic.ini", app_dir / "alembic"),
        (Path(getattr(sys, "_MEIPASS", "")) / "alembic.ini", Path(getattr(sys, "_MEIPASS", "")) / "alembic"),
    ]
    alembic_ini, script_location = next(
        ((ini, scripts) for ini, scripts in candidates if ini.exists() and scripts.exists()),
        candidates[0],
    )

    if not alembic_ini.exists():
        raise RuntimeError(f"alembic.ini not found at {alembic_ini}")

    alembic_cfg = Config(str(alembic_ini))
    alembic_cfg.set_main_option("script_location", str(script_location))

    command.upgrade(alembic_cfg, "head")
    logger.info("Migrations complete")


def run_initial_data() -> None:
    """Initialize database with default data."""
    logger.info("Initializing data...")
    from app.initial_data import init

    init()
    logger.info("Data initialization complete")


def main() -> None:
    """Run all prestart tasks."""
    run_migrations()
    run_initial_data()


if __name__ == "__main__":
    from app.core.logging import setup_logging

    setup_logging()
    main()
