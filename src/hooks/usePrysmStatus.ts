import { useState, useEffect, useCallback } from "react";
import { addEventListener, removeEventListener } from "@decky/api";
import { getStatus, type PrysmStatus } from "../lib/backend";

const POLL_INTERVAL_MS = 3000;

const INITIAL_STATUS: PrysmStatus = {
  mode: "idle",
  viewer_url: "",
  viewer_urls: [],
  discord_running: false,
  discord_ipc: false,
  awake: false,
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
    addEventListener<[string]>("mode_changed", onModeChanged);

    return () => {
      clearInterval(interval);
      removeEventListener("mode_changed", onModeChanged);
    };
  }, [refresh]);

  return { status, loading, refresh };
}
