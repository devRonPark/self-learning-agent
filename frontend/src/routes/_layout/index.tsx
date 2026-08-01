import { createFileRoute } from "@tanstack/react-router"
import { Channel, invoke } from "@tauri-apps/api/core"
import { listen, type UnlistenFn } from "@tauri-apps/api/event"
import { useEffect, useRef, useState } from "react"
import { Button } from "@/components/ui/button"
import { Textarea } from "@/components/ui/textarea"

export const Route = createFileRoute("/_layout/")({
  component: ChatGptSpike,
  head: () => ({ meta: [{ title: "ChatGPT OAuth Spike" }] }),
})

type PersistentState =
  | "disconnected"
  | "connected"
  | "temporarily_unavailable"
  | "reauth_required"

type ExecutionState =
  | "idle"
  | "restoring"
  | "connecting"
  | "refreshing"
  | "streaming"
  | "cancelling"

type AuthStatus = {
  provider: string
  persistent_state: PersistentState
  execution_state: ExecutionState
  account_id: string | null
  expires_at_unix_seconds: number | null
}

type GatewayEnvelope =
  | { kind: "started"; request_id: string; generation: number }
  | {
      kind: "delta"
      request_id: string
      generation: number
      text: string
    }
  | { kind: "completed"; request_id: string; generation: number }
  | { kind: "cancelled"; request_id: string; generation: number }
  | {
      kind: "failed"
      request_id: string
      generation: number
      code: string
      message: string
    }

type AppError = { code: string; message: string }

const initialStatus: AuthStatus = {
  provider: "chatgpt",
  persistent_state: "disconnected",
  execution_state: "idle",
  account_id: null,
  expires_at_unix_seconds: null,
}

const isTauri = () => "__TAURI_INTERNALS__" in window

function ChatGptSpike() {
  const [status, setStatus] = useState<AuthStatus>(initialStatus)
  const [prompt, setPrompt] = useState("")
  const [response, setResponse] = useState("")
  const [requestId, setRequestId] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const activeStream = useRef<{ requestId: string; generation: number } | null>(
    null,
  )

  useEffect(() => {
    if (!isTauri()) {
      setError("이 화면은 Tauri 데스크톱 앱에서 실행해야 합니다.")
      return
    }

    let active = true
    let unlisten: UnlistenFn | undefined
    void (async () => {
      try {
        const listener = await listen<AuthStatus>(
          "provider-status-changed",
          (event) => {
            if (active) setStatus(event.payload)
          },
        )
        if (!active) {
          listener()
          return
        }
        unlisten = listener

        const current = await invoke<AuthStatus>("get_auth_status")
        if (active) setStatus(current)
      } catch (cause) {
        if (active) setError(asAppError(cause).message)
      }
    })()
    return () => {
      active = false
      unlisten?.()
    }
  }, [])

  const run = async (operation: () => Promise<void>) => {
    setError(null)
    try {
      await operation()
    } catch (cause) {
      const appError = asAppError(cause)
      setError(appError.message)
    }
  }

  const startOAuth = () =>
    run(async () => {
      const next = await invoke<AuthStatus>("start_chatgpt_oauth")
      setStatus(next)
    })

  const logout = () =>
    run(async () => {
      const next = await invoke<AuthStatus>("logout")
      setStatus(next)
      activeStream.current = null
      setRequestId(null)
      setResponse("")
    })

  const retryProvider = () =>
    run(async () => {
      const next = await invoke<AuthStatus>("retry_provider")
      setStatus(next)
    })

  const submitPrompt = () =>
    run(async () => {
      if (!prompt.trim()) {
        setError("프롬프트를 입력하세요.")
        return
      }
      setResponse("")
      const channel = new Channel<GatewayEnvelope>()
      let acceptedRequestId: string | null = null
      const earlyEvents: GatewayEnvelope[] = []

      const consumeEvent = (event: GatewayEnvelope) => {
        if (acceptedRequestId === null) {
          earlyEvents.push(event)
          return
        }
        if (event.request_id !== acceptedRequestId) return

        if (event.kind === "started") {
          activeStream.current = {
            requestId: event.request_id,
            generation: event.generation,
          }
          setRequestId(event.request_id)
          return
        }

        const active = activeStream.current
        if (!active || active.generation !== event.generation) {
          if (event.kind === "failed") {
            setRequestId(null)
            setError(event.message)
          }
          return
        }

        if (event.kind === "delta")
          setResponse((current) => current + event.text)
        if (event.kind === "completed" || event.kind === "cancelled") {
          activeStream.current = null
          setRequestId(null)
        }
        if (event.kind === "failed") {
          activeStream.current = null
          setRequestId(null)
          setError(event.message)
        }
      }
      channel.onmessage = consumeEvent
      const id = await invoke<string>("start_codex_prompt", {
        prompt: prompt.trim(),
        model: null,
        onEvent: channel,
      })
      acceptedRequestId = id
      setRequestId(id)
      for (const event of earlyEvents) consumeEvent(event)
    })

  const cancelPrompt = () =>
    requestId
      ? run(async () => {
          await invoke("cancel_codex_prompt", { requestId })
          activeStream.current = null
          setRequestId(null)
        })
      : undefined

  const busy =
    status.execution_state === "streaming" ||
    status.execution_state === "cancelling" ||
    requestId !== null

  return (
    <section className="space-y-6">
      <header className="space-y-2">
        <p className="text-sm font-medium text-primary">
          Self Learning Agent / Spike
        </p>
        <h1 className="text-3xl font-semibold tracking-tight">
          ChatGPT OAuth와 Codex Streaming
        </h1>
        <p className="text-muted-foreground">
          Token은 Rust와 Windows Credential Manager 경계를 벗어나지 않습니다.
        </p>
      </header>

      <div className="grid gap-4 md:grid-cols-[1fr_2fr]">
        <div className="rounded-lg border bg-card p-5 shadow-sm">
          <h2 className="font-semibold">Provider 상태</h2>
          <dl className="mt-4 space-y-3 text-sm">
            <StatusRow label="Provider" value={status.provider} />
            <StatusRow label="연결 상태" value={status.persistent_state} />
            <StatusRow label="실행 상태" value={status.execution_state} />
            <StatusRow label="Account ID" value={status.account_id ?? "-"} />
            <StatusRow
              label="만료 시각"
              value={formatExpiry(status.expires_at_unix_seconds)}
            />
          </dl>
          <div className="mt-5 flex flex-wrap gap-2">
            <Button
              onClick={startOAuth}
              disabled={status.execution_state === "connecting"}
            >
              ChatGPT 로그인
            </Button>
            <Button
              variant="outline"
              onClick={logout}
              disabled={status.persistent_state === "disconnected"}
            >
              로그아웃
            </Button>
            {status.persistent_state === "temporarily_unavailable" && (
              <Button variant="outline" onClick={retryProvider}>
                재시도
              </Button>
            )}
            {status.persistent_state === "reauth_required" && (
              <Button variant="outline" onClick={startOAuth}>
                다시 인증
              </Button>
            )}
          </div>
        </div>

        <div className="rounded-lg border bg-card p-5 shadow-sm">
          <h2 className="font-semibold">단일 프롬프트</h2>
          <Textarea
            className="mt-4 min-h-28"
            value={prompt}
            onChange={(event) => setPrompt(event.target.value)}
            placeholder="Codex에 보낼 프롬프트"
            disabled={busy}
          />
          <div className="mt-3 flex gap-2">
            <Button
              onClick={submitPrompt}
              disabled={busy || status.persistent_state !== "connected"}
            >
              {busy ? "Streaming 중…" : "전송"}
            </Button>
            <Button
              variant="outline"
              onClick={cancelPrompt}
              disabled={!requestId}
            >
              취소
            </Button>
          </div>
          <div
            className="mt-5 min-h-40 whitespace-pre-wrap rounded-md bg-muted p-4 text-sm"
            aria-live="polite"
          >
            {response || "Streaming 응답이 여기에 표시됩니다."}
          </div>
        </div>
      </div>

      {error && (
        <p className="rounded-md border border-destructive/50 bg-destructive/10 p-3 text-sm">
          {error}
        </p>
      )}
    </section>
  )
}

function StatusRow({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-start justify-between gap-4">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="max-w-[65%] break-all text-right font-medium">{value}</dd>
    </div>
  )
}

function formatExpiry(seconds: number | null) {
  return seconds ? new Date(seconds * 1000).toLocaleString() : "-"
}

function asAppError(cause: unknown): AppError {
  if (typeof cause === "object" && cause !== null && "message" in cause) {
    return { code: "operation_failed", message: String(cause.message) }
  }
  return { code: "operation_failed", message: errorMessage(cause) }
}

function errorMessage(cause: unknown) {
  return typeof cause === "string" ? cause : "Tauri 작업에 실패했습니다."
}
