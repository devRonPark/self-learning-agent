import secrets
from collections.abc import Generator
from typing import Annotated

import jwt
from fastapi import Depends, Header, HTTPException, status
from fastapi.security import OAuth2PasswordBearer
from jwt.exceptions import InvalidTokenError
from pydantic import ValidationError
from sqlmodel import Session

from app import crud
from app.core import security
from app.core.config import settings
from app.core.db import engine
from app.models import TokenPayload, User

# OAuth2 scheme - auto_error=False allows optional auth
reusable_oauth2 = OAuth2PasswordBearer(
    tokenUrl=f"{settings.API_V1_STR}/login/access-token",
    auto_error=False,
)


def get_db() -> Generator[Session, None, None]:
    with Session(engine) as session:
        yield session


SessionDep = Annotated[Session, Depends(get_db)]
TokenDep = Annotated[str | None, Depends(reusable_oauth2)]


def get_current_user(session: SessionDep, token: TokenDep) -> User:
    """
    Get current user from token.
    When AUTH_REQUIRED=False, returns the default local user.
    """
    if not settings.AUTH_REQUIRED:
        # Return default local user when auth is disabled
        return crud.get_or_create_default_user(
            session=session,
            email=settings.DEFAULT_USER_EMAIL,
            full_name=settings.DEFAULT_USER_NAME,
        )

    # Auth is required - validate token
    if not token:
        raise HTTPException(
            status_code=status.HTTP_401_UNAUTHORIZED,
            detail="Not authenticated",
            headers={"WWW-Authenticate": "Bearer"},
        )

    try:
        payload = jwt.decode(
            token, settings.SECRET_KEY, algorithms=[security.ALGORITHM]
        )
        token_data = TokenPayload(**payload)
    except (InvalidTokenError, ValidationError):
        raise HTTPException(
            status_code=status.HTTP_403_FORBIDDEN,
            detail="Could not validate credentials",
        )

    user = session.get(User, token_data.sub)
    if not user:
        raise HTTPException(status_code=404, detail="User not found")
    if not user.is_active:
        raise HTTPException(status_code=400, detail="Inactive user")
    return user


CurrentUser = Annotated[User, Depends(get_current_user)]


def _require_internal_auth(
    required_capability: str | None,
    x_internal_auth: Annotated[str | None, Header()] = None,
    x_internal_token: Annotated[str | None, Header()] = None,
    authorization: Annotated[str | None, Header()] = None,
    x_internal_capability: Annotated[str | None, Header()] = None,
) -> None:
    """Authenticate Tauri's local IPC calls without persisting the token."""
    supplied = x_internal_auth or x_internal_token
    if supplied is None and authorization and authorization.lower().startswith("bearer "):
        supplied = authorization[7:]
    if not supplied or not secrets.compare_digest(supplied, settings.INTERNAL_AUTH_TOKEN):
        raise HTTPException(
            status_code=status.HTTP_401_UNAUTHORIZED,
            detail="Not authenticated",
            headers={"WWW-Authenticate": "Bearer"},
        )
    if required_capability is not None and x_internal_capability != required_capability:
        raise HTTPException(status_code=status.HTTP_403_FORBIDDEN, detail="Capability denied")
    if x_internal_capability and x_internal_capability not in {
        "provider-accounts:read",
        "provider-accounts:write",
        "audit-events:write",
    }:
        raise HTTPException(status_code=status.HTTP_403_FORBIDDEN, detail="Capability denied")


def require_internal_auth(
    x_internal_auth: Annotated[str | None, Header()] = None,
    x_internal_token: Annotated[str | None, Header()] = None,
    authorization: Annotated[str | None, Header()] = None,
    x_internal_capability: Annotated[str | None, Header()] = None,
) -> None:
    _require_internal_auth(
        None, x_internal_auth, x_internal_token, authorization, x_internal_capability
    )


def require_provider_accounts_read(
    x_internal_auth: Annotated[str | None, Header()] = None,
    x_internal_token: Annotated[str | None, Header()] = None,
    authorization: Annotated[str | None, Header()] = None,
    x_internal_capability: Annotated[str | None, Header()] = None,
) -> None:
    _require_internal_auth(
        "provider-accounts:read",
        x_internal_auth,
        x_internal_token,
        authorization,
        x_internal_capability,
    )


def require_provider_accounts_write(
    x_internal_auth: Annotated[str | None, Header()] = None,
    x_internal_token: Annotated[str | None, Header()] = None,
    authorization: Annotated[str | None, Header()] = None,
    x_internal_capability: Annotated[str | None, Header()] = None,
) -> None:
    _require_internal_auth(
        "provider-accounts:write",
        x_internal_auth,
        x_internal_token,
        authorization,
        x_internal_capability,
    )


def require_audit_events_write(
    x_internal_auth: Annotated[str | None, Header()] = None,
    x_internal_token: Annotated[str | None, Header()] = None,
    authorization: Annotated[str | None, Header()] = None,
    x_internal_capability: Annotated[str | None, Header()] = None,
) -> None:
    _require_internal_auth(
        "audit-events:write",
        x_internal_auth,
        x_internal_token,
        authorization,
        x_internal_capability,
    )


InternalAuth = Annotated[None, Depends(require_internal_auth)]


def get_current_active_superuser(current_user: CurrentUser) -> User:
    if not current_user.is_superuser:
        raise HTTPException(
            status_code=403, detail="The user doesn't have enough privileges"
        )
    return current_user
