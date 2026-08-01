import os

os.environ.setdefault("INTERNAL_AUTH_TOKEN", "sidecar-test-token-" + "x" * 32)

from fastapi.testclient import TestClient

from app.core.config import settings
from app.main import app


def test_shutdown_requires_internal_token(monkeypatch):
    monkeypatch.setattr("app.main.prestart", lambda: None)
    monkeypatch.setattr("app.main.purge_expired_audit_events_best_effort", lambda: None)
    with TestClient(app) as client:
        assert client.post("/internal/shutdown").status_code == 401
        assert client.post(
            "/internal/shutdown", headers={"X-Internal-Token": "wrong"}
        ).status_code == 401


def test_shutdown_accepts_internal_token(monkeypatch):
    monkeypatch.setattr("app.main.prestart", lambda: None)
    monkeypatch.setattr("app.main.purge_expired_audit_events_best_effort", lambda: None)
    with TestClient(app) as client:
        response = client.post(
            "/internal/shutdown",
            headers={"X-Internal-Token": settings.INTERNAL_AUTH_TOKEN},
        )
        assert response.status_code == 204
        assert response.content == b""


def test_health_requires_internal_token(monkeypatch):
    monkeypatch.setattr("app.main.prestart", lambda: None)
    monkeypatch.setattr("app.main.purge_expired_audit_events_best_effort", lambda: None)
    with TestClient(app) as client:
        assert client.get("/api/v1/health").status_code == 401
        assert client.get(
            "/api/v1/health", headers={"Authorization": "Bearer wrong"}
        ).status_code == 401
        response = client.get(
            "/api/v1/health",
            headers={"Authorization": f"Bearer {settings.INTERNAL_AUTH_TOKEN}"},
        )
        assert response.status_code == 200
        assert response.json() == {"status": "healthy"}
