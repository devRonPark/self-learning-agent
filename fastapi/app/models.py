import uuid
from datetime import UTC, datetime

from pydantic import ConfigDict, EmailStr
from sqlalchemy import DateTime, UniqueConstraint
from sqlmodel import Field, Relationship, SQLModel


def get_datetime_utc() -> datetime:
    return datetime.now(UTC)


# ============================================================================
# User Models
# ============================================================================


class UserBase(SQLModel):
    email: EmailStr = Field(unique=True, index=True, max_length=255)
    is_active: bool = True
    is_superuser: bool = False
    full_name: str | None = Field(default=None, max_length=255)


class UserCreate(UserBase):
    password: str = Field(min_length=8, max_length=128)


class UserRegister(SQLModel):
    email: EmailStr = Field(max_length=255)
    password: str = Field(min_length=8, max_length=128)
    full_name: str | None = Field(default=None, max_length=255)


class UserUpdate(UserBase):
    email: EmailStr | None = Field(default=None, max_length=255)  # type: ignore
    password: str | None = Field(default=None, min_length=8, max_length=128)


class UserUpdateMe(SQLModel):
    full_name: str | None = Field(default=None, max_length=255)
    email: EmailStr | None = Field(default=None, max_length=255)


class UpdatePassword(SQLModel):
    current_password: str = Field(min_length=8, max_length=128)
    new_password: str = Field(min_length=8, max_length=128)


class User(UserBase, table=True):
    id: uuid.UUID = Field(default_factory=uuid.uuid4, primary_key=True)
    hashed_password: str
    created_at: datetime | None = Field(
        default_factory=get_datetime_utc,
        sa_type=DateTime(timezone=True),  # type: ignore
    )
    items: list["Item"] = Relationship(back_populates="owner", cascade_delete=True)


class UserPublic(UserBase):
    id: uuid.UUID
    created_at: datetime | None = None


class UsersPublic(SQLModel):
    data: list[UserPublic]
    count: int


# ============================================================================
# Item Models
# ============================================================================


class ItemBase(SQLModel):
    title: str = Field(min_length=1, max_length=255)
    description: str | None = Field(default=None, max_length=255)


class ItemCreate(ItemBase):
    pass


class ItemUpdate(ItemBase):
    title: str | None = Field(default=None, min_length=1, max_length=255)  # type: ignore


class Item(ItemBase, table=True):
    id: uuid.UUID = Field(default_factory=uuid.uuid4, primary_key=True)
    created_at: datetime | None = Field(
        default_factory=get_datetime_utc,
        sa_type=DateTime(timezone=True),  # type: ignore
    )
    owner_id: uuid.UUID = Field(
        foreign_key="user.id", nullable=False, ondelete="CASCADE"
    )
    owner: User | None = Relationship(back_populates="items")


class ItemPublic(ItemBase):
    id: uuid.UUID
    owner_id: uuid.UUID
    created_at: datetime | None = None


class ItemsPublic(SQLModel):
    data: list[ItemPublic]
    count: int


# ============================================================================
# Provider metadata and audit models
# ============================================================================


class ModelProviderAccountBase(SQLModel):
    provider_type: str = Field(min_length=1, max_length=64)
    account_id: str | None = Field(default=None, max_length=255)
    display_name: str | None = Field(default=None, max_length=255)
    connection_status: str = Field(default="disconnected", max_length=32)
    expires_at: datetime | None = Field(default=None, sa_type=DateTime(timezone=True))
    last_verified_at: datetime | None = Field(
        default=None, sa_type=DateTime(timezone=True)
    )
    last_error_code: str | None = Field(default=None, max_length=128)
    last_error_at: datetime | None = Field(
        default=None, sa_type=DateTime(timezone=True)
    )


class ModelProviderAccount(ModelProviderAccountBase, table=True):
    __tablename__ = "provider_accounts"
    __table_args__ = (UniqueConstraint("provider_type", name="uq_provider_accounts_type"),)

    id: uuid.UUID = Field(default_factory=uuid.uuid4, primary_key=True)
    created_at: datetime = Field(
        default_factory=get_datetime_utc, sa_type=DateTime(timezone=True)
    )
    updated_at: datetime = Field(
        default_factory=get_datetime_utc, sa_type=DateTime(timezone=True)
    )


class ModelProviderAccountUpdate(SQLModel):
    model_config = ConfigDict(extra="forbid")
    account_id: str | None = Field(default=None, max_length=255)
    display_name: str | None = Field(default=None, max_length=255)
    connection_status: str = Field(default="disconnected", max_length=32)
    expires_at: datetime | None = Field(default=None, sa_type=DateTime(timezone=True))
    last_verified_at: datetime | None = Field(
        default=None, sa_type=DateTime(timezone=True)
    )
    last_error_code: str | None = Field(default=None, max_length=128)
    last_error_at: datetime | None = Field(
        default=None, sa_type=DateTime(timezone=True)
    )


class ModelProviderAccountPublic(ModelProviderAccountBase):
    id: uuid.UUID
    created_at: datetime
    updated_at: datetime


class AuditEventBase(SQLModel):
    event_id: str = Field(min_length=1, max_length=255)
    request_id: str | None = Field(default=None, max_length=255)
    sequence: int | None = Field(default=None, ge=0)
    retry_count: int | None = Field(default=None, ge=0)
    event_type: str = Field(min_length=1, max_length=128)
    provider_type: str | None = Field(default=None, max_length=64)
    account_id: str | None = Field(default=None, max_length=255)
    connection_status: str | None = Field(default=None, max_length=64)
    outcome: str | None = Field(default=None, max_length=64)
    error_code: str | None = Field(default=None, max_length=128)
    occurred_at: datetime | None = Field(default=None, sa_type=DateTime(timezone=True))


class AuditEvent(AuditEventBase, table=True):
    __tablename__ = "audit_events"
    __table_args__ = (
        UniqueConstraint("event_id", name="uq_audit_events_event_id"),
        UniqueConstraint(
            "request_id", "sequence", name="uq_audit_events_request_sequence"
        ),
    )

    id: uuid.UUID = Field(default_factory=uuid.uuid4, primary_key=True)
    created_at: datetime = Field(
        default_factory=get_datetime_utc, sa_type=DateTime(timezone=True)
    )


class AuditEventCreate(AuditEventBase):
    model_config = ConfigDict(extra="forbid")


class AuditEventPublic(AuditEventBase):
    id: uuid.UUID
    created_at: datetime


# ============================================================================
# Utility Models
# ============================================================================


class Message(SQLModel):
    message: str


class Token(SQLModel):
    access_token: str
    token_type: str = "bearer"


class TokenPayload(SQLModel):
    sub: str | None = None
