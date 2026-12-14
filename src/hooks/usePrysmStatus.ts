import { useState, useEffect, useCallback } from "react";
import { addEventListener, removeEventListener, toaster } from "@decky/api";
import { getStatus, type PrysmStatus } from "../lib/backend";

const POLL_INTERVAL_MS = 3000;

const INITIAL_STATUS: PrysmStatus = {
  mode: "idle",
  viewer_url: "",
  discord_running: false,
  discord_ipc: false,
};

/** Backend status, refreshed every few seconds and whenever the mode changes. */
export function usePrysmStatus() {
  const [status, setStatus] = useState<PrysmStatus>(INITIAL_STATUS);
  const [loading, setLoading] = useState(true);

  const refresh = useCallback(async () => {
    try {
      setStatus(await getStatus());
    } catch {
      // Backend not ready yet
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    refresh();
    const interval = setInterval(refresh, POLL_INTERVAL_MS);
    const onModeChanged = () => refresh();
    // Sent by the backend when automatic recovery gives up.
    const onStreamError = (message: string) => toaster.toast({ title: "Prysm", body: message });
    addEventListener<[string]>("mode_changed", onModeChanged);
    addEventListener<[string]>("stream_error", onStreamError);

    return () => {
      clearInterval(interval);
      removeEventListener("mode_changed", onModeChanged);
      removeEventListener("stream_error", onStreamError);
    };
  }, [refresh]);

  return { status, loading, refresh };
}
