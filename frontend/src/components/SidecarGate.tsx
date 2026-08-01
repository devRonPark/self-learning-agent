import { invoke } from "@tauri-apps/api/core"
import { listen } from "@tauri-apps/api/event"
import { useEffect, useState, type ReactNode } from "react"
import { OpenAPI } from "../client/core/OpenAPI"

type SidecarStatus = {
  status: "starting" | "ready" | "failed" | "stopped"
  api_base_url: string | null
  error_code: string | null
  message: string
}

export function SidecarGate({ children }: { children: ReactNode }) {
  const [sidecar, setSidecar] = useState<SidecarStatus | null>(null)

  useEffect(() => {
    let active = true
    let unlisten: (() => void) | undefined

    const apply = (status: SidecarStatus) => {
      if (!active) return
      setSidecar(status)
      if (status.status === "ready" && status.api_base_url) {
        OpenAPI.BASE = status.api_base_url
      }
    }

    void (async () => {
      try {
        const removeListener = await listen<SidecarStatus>("sidecar-state-changed", (event) => {
          apply(event.payload)
        })
        if (!active) {
          removeListener()
          return
        }
        unlisten = removeListener
        apply(await invoke<SidecarStatus>("get_sidecar_status"))
      } catch {
        apply({
          status: "failed",
          api_base_url: null,
          error_code: "sidecar_status_unavailable",
          message: "Local backend status is unavailable. Restart the app.",
        })
      }
    })()

    return () => {
      active = false
      unlisten?.()
    }
  }, [])

  if (!sidecar || sidecar.status === "starting") {
    return <main aria-live="polite">Starting local backend…</main>
  }

  if (sidecar.status !== "ready") {
    return (
      <main aria-live="assertive">
        <h1>Backend unavailable</h1>
        <p>{sidecar.message}</p>
        {sidecar.error_code && <p>Error code: {sidecar.error_code}</p>}
      </main>
    )
  }

  return <>{children}</>
}
