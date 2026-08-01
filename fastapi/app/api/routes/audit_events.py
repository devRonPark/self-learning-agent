from fastapi import APIRouter, Depends, HTTPException, status
from sqlalchemy.exc import IntegrityError
from sqlmodel import select

from app.api.deps import SessionDep, require_audit_events_write
from app.models import AuditEvent, AuditEventCreate, AuditEventPublic

router = APIRouter(prefix="/audit-events", tags=["audit-events"])


@router.post("", response_model=AuditEventPublic, status_code=status.HTTP_201_CREATED)
def create_audit_event(
    event: AuditEventCreate,
    session: SessionDep,
    _auth: None = Depends(require_audit_events_write),
) -> AuditEvent:
    if event.request_id is not None and event.sequence is None:
        raise HTTPException(status_code=422, detail="sequence is required with request_id")
    if event.request_id is None and event.sequence is not None:
        raise HTTPException(status_code=422, detail="sequence requires request_id")

    existing = session.exec(
        select(AuditEvent).where(AuditEvent.event_id == event.event_id)
    ).first()
    if existing:
        if audit_event_payload(existing) == audit_event_payload(event):
            return existing
        raise HTTPException(status_code=409, detail="Audit event conflicts")
    if event.request_id is not None:
        existing = session.exec(
            select(AuditEvent).where(
                AuditEvent.request_id == event.request_id,
                AuditEvent.sequence == event.sequence,
            )
        ).first()
        if existing:
            if audit_event_payload(existing) == audit_event_payload(event):
                return existing
            raise HTTPException(status_code=409, detail="Audit event conflicts")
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
            if audit_event_payload(replay) == audit_event_payload(event):
                return replay
            raise HTTPException(status_code=409, detail="Audit event conflicts")
        if event.request_id is not None:
            replay = session.exec(
                select(AuditEvent).where(
                    AuditEvent.request_id == event.request_id,
                    AuditEvent.sequence == event.sequence,
                )
            ).first()
            if replay:
                if audit_event_payload(replay) == audit_event_payload(event):
                    return replay
                raise HTTPException(status_code=409, detail="Audit event conflicts")
        raise HTTPException(status_code=409, detail="Audit event conflicts")
    session.refresh(record)
    return record


def audit_event_payload(event: AuditEvent | AuditEventCreate) -> tuple[object, ...]:
    return tuple(
        getattr(event, field)
        for field in (
            "request_id",
            "sequence",
            "retry_count",
            "event_type",
            "provider_type",
            "account_id",
            "connection_status",
            "outcome",
            "error_code",
            "occurred_at",
        )
    )
