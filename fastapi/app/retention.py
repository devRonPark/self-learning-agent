from datetime import UTC, datetime, timedelta

from loguru import logger
from sqlmodel import Session, delete

from app.core.db import engine
from app.models import AuditEvent


def purge_expired_audit_events(
    session: Session, *, now: datetime | None = None, retention_days: int = 30
) -> int:
    cutoff = (now or datetime.now(UTC)) - timedelta(days=retention_days)
    result = session.exec(delete(AuditEvent).where(AuditEvent.created_at < cutoff))
    session.commit()
    return result.rowcount or 0


def purge_expired_audit_events_best_effort() -> None:
    try:
        with Session(engine) as session:
            count = purge_expired_audit_events(session)
        if count:
            logger.info("Purged {} expired audit events", count)
    except Exception:
        logger.exception("Audit event retention cleanup failed")
