"""Kontext-Links (/k/<token>) und Kontext an Chats (Text, Termin, Smart Board)

Revision ID: 0028
Revises: 0027
"""
from alembic import op
import sqlalchemy as sa

revision = "0028"
down_revision = "0027"
branch_labels = None
depends_on = None


def upgrade() -> None:
    with op.batch_alter_table("chats") as b:
        b.add_column(sa.Column("context", sa.Text(), nullable=False, server_default=""))
        b.add_column(sa.Column("context_event", sa.String(64), nullable=True))
        b.add_column(sa.Column("context_board", sa.String(32), nullable=True))
    op.create_table(
        "context_links",
        sa.Column("id", sa.String(12), primary_key=True),
        sa.Column("token", sa.String(32), nullable=False),
        sa.Column("title", sa.String(120), nullable=False),
        sa.Column("context", sa.Text(), nullable=False, server_default=""),
        sa.Column("event_id", sa.String(64), nullable=True),
        sa.Column("chat_id", sa.String(12), sa.ForeignKey("chats.id", ondelete="SET NULL"), nullable=True),
        sa.Column("created_by", sa.String(32), nullable=False, server_default="user"),
        sa.Column("expires_at", sa.DateTime(timezone=True), nullable=True),
        sa.Column("opened_at", sa.DateTime(timezone=True), nullable=True),
        sa.Column("uses", sa.Integer(), nullable=False, server_default="0"),
        sa.Column("created_at", sa.DateTime(timezone=True), nullable=False),
    )
    op.create_index("ix_context_links_token", "context_links", ["token"], unique=True)


def downgrade() -> None:
    op.drop_index("ix_context_links_token", table_name="context_links")
    op.drop_table("context_links")
    with op.batch_alter_table("chats") as b:
        b.drop_column("context_board")
        b.drop_column("context_event")
        b.drop_column("context")
