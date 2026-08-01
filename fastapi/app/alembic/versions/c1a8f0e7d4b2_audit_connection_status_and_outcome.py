"""Add explicit connection status and outcome to audit events.

Revision ID: c1a8f0e7d4b2
Revises: 9b4f1d7c2e10
"""

from alembic import op
import sqlalchemy as sa

revision = "c1a8f0e7d4b2"
down_revision = "9b4f1d7c2e10"
branch_labels = None
depends_on = None


def upgrade() -> None:
    with op.batch_alter_table("audit_events") as batch:
        batch.alter_column("status", new_column_name="outcome")
        batch.add_column(sa.Column("connection_status", sa.String(length=64), nullable=True))
        batch.add_column(sa.Column("retry_count", sa.Integer(), nullable=True))


def downgrade() -> None:
    with op.batch_alter_table("audit_events") as batch:
        batch.drop_column("connection_status")
        batch.drop_column("retry_count")
        batch.alter_column("outcome", new_column_name="status")
