import os
from datetime import UTC, datetime, timedelta

os.environ.setdefault("INTERNAL_AUTH_TOKEN", "test-internal-token-" + "x" * 32)

from fastapi.testclient import TestClient
from sqlalchemy.pool import StaticPool
from sqlmodel import Session, SQLModel, create_engine, select

from app.api.deps import get_db
from app.core.config import settings
from app.main import app
from app.models import AuditEvent
from app.retention import purge_expired_audit_events

engine = create_engine(
    "sqlite://", connect_args={"check_same_thread": False}, poolclass=StaticPool
)
SQLModel.metadata.create_all(engine)


def override_db():
    with Session(engine) as session:
        yield session


def test_provider_api_auth_and_idempotent_upsert(monkeypatch):
    monkeypatch.setattr("app.main.prestart", lambda: None)
    monkeypatch.setattr("app.main.purge_expired_audit_events_best_effort", lambda: None)
    app.dependency_overrides[get_db] = override_db
    try:
        with TestClient(app) as client:
            assert client.get("/api/v1/provider-accounts/chatgpt").status_code == 401
            headers = {"X-Internal-Auth": settings.INTERNAL_AUTH_TOKEN}
            assert client.get(
                "/api/v1/provider-accounts/chatgpt",
                headers={"X-Internal-Auth": "wrong-token", "X-Internal-Capability": "provider-accounts:read"},
            ).status_code == 401
            body = {
                "account_id": "acct-1",
                "display_name": "ChatGPT",
                "connection_status": "connected",
            }
            assert client.get(
                "/api/v1/provider-accounts/chatgpt",
                headers={**headers, "X-Internal-Capability": "provider-accounts:write"},
            ).status_code == 403
            assert client.put("/api/v1/provider-accounts/chatgpt", json=body, headers=headers).status_code == 403
            write_headers = {**headers, "X-Internal-Capability": "provider-accounts:write"}
            first = client.put("/api/v1/provider-accounts/chatgpt", json=body, headers=write_headers)
            second = client.put("/api/v1/provider-accounts/chatgpt", json=body, headers=write_headers)
            assert first.status_code == second.status_code == 200
            assert first.json()["id"] == second.json()["id"]
            assert "credential" not in first.json()
            assert client.get(
                "/api/v1/provider-accounts/chatgpt",
                headers={**headers, "X-Internal-Capability": "provider-accounts:read"},
            ).status_code == 200
    finally:
        app.dependency_overrides.clear()


def test_audit_idempotency_and_sensitive_fields(monkeypatch):
    monkeypatch.setattr("app.main.prestart", lambda: None)
    monkeypatch.setattr("app.main.purge_expired_audit_events_best_effort", lambda: None)
    app.dependency_overrides[get_db] = override_db
    headers = {
        "X-Internal-Auth": settings.INTERNAL_AUTH_TOKEN,
        "X-Internal-Capability": "audit-events:write",
    }
    event = {
        "event_id": "event-1",
        "request_id": "request-1",
        "sequence": 0,
        "event_type": "provider_verified",
        "provider_type": "chatgpt",
        "connection_status": "connected",
        "outcome": "success",
    }
    try:
        with TestClient(app) as client:
            first = client.post("/api/v1/audit-events", json=event, headers=headers)
            replay = client.post("/api/v1/audit-events", json=event, headers=headers)
            assert first.status_code == 201
            assert replay.status_code == 201
            assert replay.json()["id"] == first.json()["id"]
            same_sequence_different_event_id = client.post(
                "/api/v1/audit-events",
                json={**event, "event_id": "event-2"},
                headers=headers,
            )
            assert same_sequence_different_event_id.status_code == 201
            assert same_sequence_different_event_id.json()["id"] == first.json()["id"]
            conflicting_payload = client.post(
                "/api/v1/audit-events",
                json={**event, "event_id": "event-3", "outcome": "failure"},
                headers=headers,
            )
            assert conflicting_payload.status_code == 409
            assert client.post("/api/v1/audit-events", json=event).status_code == 401
            assert client.post(
                "/api/v1/audit-events",
                json={**event, "event_id": "event-4", "sequence": 4},
                headers={"X-Internal-Auth": settings.INTERNAL_AUTH_TOKEN},
            ).status_code == 403
            assert client.post(
                "/api/v1/audit-events",
                json={**event, "event_id": "event-2", "sequence": 1},
                headers=headers,
            ).status_code == 201
            assert client.post(
                "/api/v1/audit-events",
                json={**event, "event_id": "event-3", "credential": "secret"},
                headers=headers,
            ).status_code == 422
    finally:
        app.dependency_overrides.clear()


def test_audit_retention_is_separate_and_testable():
    with Session(engine) as session:
        old = AuditEvent(
            event_id="old-event", event_type="test", created_at=datetime.now(UTC) - timedelta(days=31)
        )
        session.add(old)
        session.commit()
        assert purge_expired_audit_events(session, now=datetime.now(UTC)) == 1
        assert session.exec(select(AuditEvent).where(AuditEvent.event_id == "old-event")).first() is None
