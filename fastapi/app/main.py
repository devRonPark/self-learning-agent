import asyncio
import json
import secrets
import sys
from contextlib import asynccontextmanager

from fastapi import Depends, FastAPI, Header, HTTPException, Response, status
from fastapi.middleware.cors import CORSMiddleware

from app.api.main import api_router
from app.api.deps import require_internal_auth
from app.core.config import settings
from app.core.logging import setup_logging
from app.prestart import main as prestart
from app.retention import purge_expired_audit_events_best_effort

# Setup loguru logging (intercepts standard logging)
setup_logging()


@asynccontextmanager
async def lifespan(app: FastAPI):  # noqa: ARG001
    """Application lifespan handler - runs on startup and shutdown."""
    # Startup: Run migrations and initialize data
    prestart()
    purge_expired_audit_events_best_effort()
    retention_task = asyncio.create_task(_retention_loop())
    yield
    retention_task.cancel()
    await asyncio.gather(retention_task, return_exceptions=True)


async def _retention_loop() -> None:
    while True:
        await asyncio.sleep(24 * 60 * 60)
        await asyncio.to_thread(purge_expired_audit_events_best_effort)


app = FastAPI(
    title=settings.PROJECT_NAME,
    openapi_url=f"{settings.API_V1_STR}/openapi.json",
    lifespan=lifespan,
)

# Set only while the process-owned entry point is serving. The shutdown route
# uses this in-memory handle and never persists or exposes it.
_server = None

# CORS middleware for local development
# In production Tauri app, requests come from tauri://localhost
app.add_middleware(
    CORSMiddleware,
    allow_origins=[
        "http://localhost:1420",  # Vite dev server
        "http://127.0.0.1:1420",
        "tauri://localhost",      # Tauri webview
        "https://tauri.localhost",
    ],
    allow_credentials=True,
    allow_methods=["*"],
    allow_headers=["*"],
)


@app.get("/")
def root():
    """Root endpoint - basic info."""
    return {
        "name": settings.PROJECT_NAME,
        "version": "0.1.0",
        "auth_required": settings.AUTH_REQUIRED,
    }


@app.get(f"{settings.API_V1_STR}/health", dependencies=[Depends(require_internal_auth)])
def health_check():
    """Health check endpoint for sidecar readiness."""
    return {"status": "healthy"}


@app.post("/internal/shutdown", status_code=status.HTTP_204_NO_CONTENT, include_in_schema=False)
async def shutdown(
    x_internal_token: str | None = Header(default=None, alias="X-Internal-Token"),
) -> Response:
    """Request graceful shutdown from the Tauri-owned process only."""
    if not x_internal_token or not secrets.compare_digest(
        x_internal_token, settings.INTERNAL_AUTH_TOKEN
    ):
        raise HTTPException(
            status_code=status.HTTP_401_UNAUTHORIZED,
            detail="Not authenticated",
            headers={"WWW-Authenticate": "Bearer"},
        )
    if _server is not None:
        _server.should_exit = True
    return Response(status_code=status.HTTP_204_NO_CONTENT)


app.include_router(api_router, prefix=settings.API_V1_STR)


if __name__ == "__main__":
    # Run both development and frozen builds through the same process-owned
    # entry point. Uvicorn's default CLI cannot reliably expose the OS-picked
    # port, so bind the socket here and emit the machine-readable message once.
    import uvicorn

    # Frozen sidecars must finish schema preparation before Uvicorn binds.
    if getattr(__import__("sys"), "frozen", False):
        prestart()

    config = uvicorn.Config(app, host=settings.HOST, port=settings.PORT, log_level="info")
    server = uvicorn.Server(config)
    _server = server
    sock = config.bind_socket()
    address = sock.getsockname()
    sys.stdout.write(
        json.dumps(
            {"event": "bound", "host": address[0], "port": address[1]},
            separators=(",", ":"),
        )
        + "\n"
    )
    sys.stdout.flush()
    server.run(sockets=[sock])
