"""Small HTTP client for exercising the Rust Local Model Gateway contract."""

from __future__ import annotations

import json
import os
from collections.abc import Iterator
from dataclasses import dataclass
from typing import Any
from uuid import UUID

import httpx


@dataclass(frozen=True)
class GatewayEvent:
    event: str
    data: dict[str, Any]


class GatewayClient:
    def __init__(
        self,
        base_url: str | None = None,
        token: str | None = None,
        *,
        client: httpx.Client | None = None,
    ) -> None:
        self.base_url = (base_url or os.environ["LOCAL_MODEL_GATEWAY_URL"]).rstrip("/")
        self.token = token or os.environ["LOCAL_MODEL_GATEWAY_TOKEN"]
        self._client = client or httpx.Client(timeout=None)
        self._owns_client = client is None

    def close(self) -> None:
        if self._owns_client:
            self._client.close()

    def __enter__(self) -> GatewayClient:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    @property
    def _headers(self) -> dict[str, str]:
        return {"Authorization": f"Bearer {self.token}"}

    def health(self) -> httpx.Response:
        return self._client.get(f"{self.base_url}/health", headers=self._headers)

    def stream_responses(
        self,
        request_id: str,
        input_text: str,
        model: str | None = None,
    ) -> Iterator[GatewayEvent]:
        UUID(request_id)
        payload: dict[str, Any] = {
            "request_id": request_id,
            "input": input_text,
            "stream": True,
        }
        if model is not None:
            payload["model"] = model
        with self._client.stream(
            "POST",
            f"{self.base_url}/v1/responses",
            headers={**self._headers, "Accept": "text/event-stream"},
            json=payload,
        ) as response:
            if response.status_code != httpx.codes.OK:
                response.read()
                response.raise_for_status()
            yield from self._events(response.iter_lines())

    def cancel(self, request_id: str) -> httpx.Response:
        UUID(request_id)
        return self._client.post(
            f"{self.base_url}/v1/responses/{request_id}/cancel",
            headers=self._headers,
        )

    @staticmethod
    def _events(lines: Iterator[str]) -> Iterator[GatewayEvent]:
        event_name = "message"
        data_lines: list[str] = []
        for line in lines:
            if line.startswith("event:"):
                event_name = line.removeprefix("event:").strip()
            elif line.startswith("data:"):
                data_lines.append(line.removeprefix("data:").lstrip())
            elif not line and data_lines:
                yield GatewayEvent(event_name, json.loads("\n".join(data_lines)))
                event_name = "message"
                data_lines = []
        if data_lines:
            yield GatewayEvent(event_name, json.loads("\n".join(data_lines)))
