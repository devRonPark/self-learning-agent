from fastapi import APIRouter, HTTPException, status
from sqlalchemy.exc import IntegrityError
from sqlmodel import select

from app.api.deps import InternalAuth, SessionDep
from app.models import AuditEvent, AuditEventCreate, AuditEventPublic

router = APIRouter(prefix="/audit-events", tags=["audit-events"])


@router.post("", response_model=AuditEventPublic, status_code=status.HTTP_201_CREATED)
def create_audit_event(
    event: AuditEventCreate, session: SessionDep, _auth: InternalAuth
) -> AuditEvent:
    if event.request_id is not None and event.sequence is None:
        raise HTTPException(status_code=422, detail="sequence is required with request_id")
    if event.request_id is None and event.sequence is not None:
        raise HTTPException(status_code=422, detail="sequence requires request_id")

    existing = session.exec(
        select(AuditEvent).where(AuditEvent.event_id == event.event_id)
    ).first()
    if existing:
        return existing
    if event.request_id is not None:
        existing = session.exec(
            select(AuditEvent).where(
                AuditEvent.request_id == event.request_id,
                AuditEvent.sequence == event.sequence,
            )
        ).first()
        if existing:
            return existing
    record = AuditEvent.model_validate(event)
    session.add(record)
    try:
        session.commit()
    except IntegrityError:
        session.rollback()
        replay = session.exec(
            select(AuditEvent).where(AuditEvent.event_id == event.event_id)
        ).first()
        if replay:
            return replay
        raise HTTPException(status_code=409, detail="Audit event conflicts")
    session.refresh(record)
    return record
