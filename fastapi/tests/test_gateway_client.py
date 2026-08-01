from __future__ import annotations

import json
from uuid import uuid4

import httpx

from tests.gateway_client import GatewayClient


def test_streaming_client_reads_responses_events_and_authenticates() -> None:
    request_id = str(uuid4())
    seen: dict[str, object] = {}

    def handler(request: httpx.Request) -> httpx.Response:
        seen["authorization"] = request.headers["authorization"]
        seen["body"] = json.loads(request.content)
        stream = httpx.ByteStream(
            b'event: response.created\ndata: {"type":"response.created"}\n\n'
            b'event: response.output_text.delta\ndata: {"delta":"hello"}\n\n'
            b'event: response.completed\ndata: {"type":"response.completed"}\n\n'
        )
        return httpx.Response(200, headers={"content-type": "text/event-stream"}, stream=stream)

    transport = httpx.MockTransport(handler)
    with GatewayClient("http://127.0.0.1:43210", "ephemeral-test-token", client=httpx.Client(transport=transport)) as client:
        events = list(client.stream_responses(request_id, "hello", "gpt-5.4"))

    assert seen["authorization"] == "Bearer ephemeral-test-token"
    assert seen["body"] == {
        "request_id": request_id,
        "input": "hello",
        "model": "gpt-5.4",
        "stream": True,
    }
    assert [event.event for event in events] == [
        "response.created",
        "response.output_text.delta",
        "response.completed",
    ]
    assert events[1].data["delta"] == "hello"


def test_cancel_uses_same_bearer_token_and_request_id() -> None:
    request_id = str(uuid4())
    seen: dict[str, str] = {}

    def handler(request: httpx.Request) -> httpx.Response:
        seen["authorization"] = request.headers["authorization"]
        seen["path"] = request.url.path
        return httpx.Response(202, json={"status": "cancelling", "request_id": request_id})

    with GatewayClient(
        "http://127.0.0.1:43210",
        "ephemeral-test-token",
        client=httpx.Client(transport=httpx.MockTransport(handler)),
    ) as client:
        response = client.cancel(request_id)

    assert response.status_code == 202
    assert seen == {
        "authorization": "Bearer ephemeral-test-token",
        "path": f"/v1/responses/{request_id}/cancel",
    }
