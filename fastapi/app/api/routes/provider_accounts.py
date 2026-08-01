from fastapi import APIRouter, Depends, HTTPException
from sqlmodel import select

from app.api.deps import (
    SessionDep,
    require_provider_accounts_read,
    require_provider_accounts_write,
)
from app.models import (
    ModelProviderAccount,
    ModelProviderAccountPublic,
    ModelProviderAccountUpdate,
)

router = APIRouter(prefix="/provider-accounts", tags=["provider-accounts"])


@router.get("/{provider_type}", response_model=ModelProviderAccountPublic)
def get_provider_account(
    provider_type: str, session: SessionDep, _auth: None = Depends(require_provider_accounts_read)
) -> ModelProviderAccount:
    account = session.exec(
        select(ModelProviderAccount).where(
            ModelProviderAccount.provider_type == provider_type
        )
    ).first()
    if account is None:
        raise HTTPException(status_code=404, detail="Provider account not found")
    return account


@router.put("/{provider_type}", response_model=ModelProviderAccountPublic)
def put_provider_account(
    provider_type: str,
    update: ModelProviderAccountUpdate,
    session: SessionDep,
    _auth: None = Depends(require_provider_accounts_write),
) -> ModelProviderAccount:
    account = session.exec(
        select(ModelProviderAccount).where(
            ModelProviderAccount.provider_type == provider_type
        )
    ).first()
    if account is None:
        account = ModelProviderAccount(
            provider_type=provider_type, **update.model_dump()
        )
        session.add(account)
    else:
        for key, value in update.model_dump().items():
            setattr(account, key, value)
        from app.models import get_datetime_utc

        account.updated_at = get_datetime_utc()
    session.commit()
    session.refresh(account)
    return account
