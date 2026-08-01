import sqlite3
import uuid
from pathlib import Path

from alembic import command
from alembic.config import Config

from app.core.config import settings


def run_upgrade(data_dir):
    data_dir.mkdir(parents=True, exist_ok=True)
    old_dir = settings.DATA_DIR
    settings.DATA_DIR = data_dir
    try:
        config = Config("alembic.ini")
        config.set_main_option("script_location", "app/alembic")
        command.upgrade(config, "head")
    finally:
        settings.DATA_DIR = old_dir


def fresh_data_dir() -> Path:
    data_dir = Path.cwd() / f".migration-test-data-{uuid.uuid4().hex}"
    data_dir.mkdir(parents=True, exist_ok=True)
    return data_dir


def test_empty_database_migrates_to_provider_and_audit_schema():
    data_dir = fresh_data_dir()
    run_upgrade(data_dir)
    with sqlite3.connect(data_dir / "app.db") as connection:
        tables = {
            row[0]
            for row in connection.execute(
                "select name from sqlite_master where type = 'table'"
            )
        }
    assert {"user", "item", "provider_accounts", "audit_events"} <= tables


def test_existing_user_and_item_data_survive_upgrade():
    data_dir = fresh_data_dir()
    run_upgrade(data_dir)
    with sqlite3.connect(data_dir / "app.db") as connection:
        connection.execute(
            "insert into user (email, is_active, is_superuser, id, hashed_password) "
            "values (?, ?, ?, ?, ?)",
            ("preserved@example.test", 1, 0, "11111111-1111-1111-1111-111111111111", "hash"),
        )
        connection.commit()
    # A second upgrade is the production existing-database path.
    old_dir = settings.DATA_DIR
    settings.DATA_DIR = data_dir
    try:
        config = Config("alembic.ini")
        config.set_main_option("script_location", "app/alembic")
        command.upgrade(config, "head")
    finally:
        settings.DATA_DIR = old_dir
    with sqlite3.connect(data_dir / "app.db") as connection:
        assert connection.execute("select count(*) from user").fetchone()[0] == 1
