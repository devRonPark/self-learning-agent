from fastapi import APIRouter

from app.api.routes import audit_events, items, login, provider_accounts, users, window

api_router = APIRouter()
api_router.include_router(login.router)
api_router.include_router(users.router)
api_router.include_router(items.router)
api_router.include_router(window.router, tags=["window"])
api_router.include_router(provider_accounts.router)
api_router.include_router(audit_events.router)
