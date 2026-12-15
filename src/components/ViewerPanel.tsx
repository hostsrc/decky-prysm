import { useState, useEffect, useRef } from "react";
import {
  ButtonItem,
  PanelSectionRow,
  DropdownItem,
  Field,
  ToggleField,
} from "@decky/ui";
import { toaster } from "@decky/api";
import {
  viewerStart,
  viewerApply,
  viewerStop,
  setSetting,
  getStreamStats,
  type PrysmStatus,
  type PrysmSettings,
  type StreamStats,
} from "../lib/backend";

interface ViewerPanelProps {
  status: PrysmStatus;
  settings: PrysmSettings;
  onRefresh: () => void;
  onSettingsRefresh: () => void;
}

const QUALITY_OPTIONS = [
  { data: "480p30", label: "480p 30fps" },
  { data: "720p30", label: "720p 30fps" },
  { data: "720p60", label: "720p 60fps" },
  { data: "720p90", label: "720p 90fps" },
  { data: "720p120", label: "720p 120fps" },
  { data: "1080p30", label: "1080p 30fps" },
  { data: "1080p60", label: "1080p 60fps" },
  { data: "1080p90", label: "1080p 90fps" },
  { data: "1080p120", label: "1080p 120fps" },
  { data: "1440p60", label: "1440p 60fps" },
  { data: "native60", label: "Native 60fps" },
];

const METHOD_OPTIONS = [
  { data: "mpegts", label: "MPEG-TS (~500ms)" },
  { data: "webrtc", label: "WebRTC (~200ms)" },
];

// Which program serves WebRTC. Rust is the default; MediaMTX is the fallback
// (docs/STREAMING.md explains when to pick which).
const ENGINE_OPTIONS = [
  { data: "rust", label: "Rust (default)" },
  { data: "mediamtx", label: "MediaMTX (fallback)" },
];

// Long values (URLs, DNS names) wrap on their own full-width line.
const ADDRESS_STYLE = { fontSize: "14px", wordBreak: "break-all" as const, whiteSpace: "normal" as const };

function methodLabel(method: string | undefined, engine: string | undefined): string {
  if (method === "mpegts") return "MPEG-TS";
  if (method === "webrtc") return engine === "mediamtx" ? "WebRTC (MediaMTX)" : "WebRTC (Rust)";
  return method ?? "";
}

function formatBytes(bytes: number): string {
  if (bytes > 1e9) return (bytes / 1e9).toFixed(1) + " GB";
  if (bytes > 1e6) return (bytes / 1e6).toFixed(1) + " MB";
  if (bytes > 1e3) return (bytes / 1e3).toFixed(0) + " KB";
  return bytes + " B";
}

export function ViewerPanel({ status, settings, onRefresh, onSettingsRefresh }: ViewerPanelProps) {
  const [busy, setBusy] = useState(false);
  const [stats, setStats] = useState<StreamStats | null>(null);
  const intervalRef = useRef<ReturnType<typeof setInterval>>(undefined);
  const isLive = status.mode === "viewer";

  // Poll stats when streaming
  useEffect(() => {
    if (isLive) {
      const poll = async () => {
        try {
          const s = await getStreamStats();
          setStats(s);
        } catch {
          // ignore
        }
      };
      poll();
      intervalRef.current = setInterval(poll, 3000);
      return () => clearInterval(intervalRef.current);
    } else {
      setStats(null);
    }
  }, [isLive]);

  const handleStart = async () => {
    setBusy(true);
    try {
      const result = await viewerStart();
      if (result.success) {
        toaster.toast({ title: "Prysm", body: result.url ?? "Streaming started" });
      } else {
        toaster.toast({ title: "Prysm", body: result.error ?? "Failed to start" });
      }
      onRefresh();
    } finally {
      setBusy(false);
    }
  };

  // Quality and Stream audio apply to a live stream too: on WebRTC a quality
  // change keeps viewers connected; anything else restarts the stream and the
  // viewer pages reconnect by themselves.
  const applyLive = async () => {
    if (!isLive) return;
    setBusy(true);
    try {
      const result = await viewerApply();
      if (!result.success) {
        toaster.toast({ title: "Prysm", body: result.error ?? "Couldn't apply the change" });
      }
    } finally {
      setBusy(false);
      onRefresh();
    }
  };

  const handleStop = async () => {
    setBusy(true);
    try {
      await viewerStop();
      toaster.toast({ title: "Prysm", body: "Stopped" });
      onRefresh();
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      {/* Start / Stop - always first */}
      <PanelSectionRow>
        <ButtonItem
          layout="below"
          onClick={isLive ? handleStop : handleStart}
          disabled={busy}
        >
          {busy ? "Working..." : isLive ? "Stop Streaming" : "Start Streaming"}
        </ButtonItem>
      </PanelSectionRow>

      {/* Status */}
      <PanelSectionRow>
        <Field label="Status">
          {isLive ? "Streaming" : "Ready"}
        </Field>
      </PanelSectionRow>

      {/* Live stats when streaming */}
      {isLive &&
        (status.viewer_urls?.length
          ? status.viewer_urls
          : status.viewer_url
            ? [{ label: "URL", url: status.viewer_url, name_url: "" }]
            : []
        ).map((address) => (
          <PanelSectionRow key={address.url}>
            {/* Below the label, full width: an inline URL was cut off at the panel's edge. */}
            <Field label={address.label} childrenLayout="below">
              <div style={ADDRESS_STYLE}>{address.url}</div>
              {address.name_url && (
                <div style={{ ...ADDRESS_STYLE, opacity: 0.7 }}>{address.name_url}</div>
              )}
            </Field>
          </PanelSectionRow>
        ))}

      {isLive && stats && (
        <>
          <PanelSectionRow>
            <Field label="Viewers">
              {stats.clients}
            </Field>
          </PanelSectionRow>
          {settings.per_player_streams && settings.webrtc_engine === "rust" && (
            <PanelSectionRow>
              <Field label="Players">{stats.players ?? 0}</Field>
            </PanelSectionRow>
          )}
          {status.awake && (
            <PanelSectionRow>
              <Field label="Sleep">Paused</Field>
            </PanelSectionRow>
          )}
          <PanelSectionRow>
            <Field label="Sent">
              {formatBytes(stats.total_bytes)}
            </Field>
          </PanelSectionRow>
          <PanelSectionRow>
            <Field label="Encoder" childrenLayout="below">
              <div style={ADDRESS_STYLE}>
                {stats.capture_alive ? "Active" : "Down"} · {stats.quality} · {methodLabel(stats.method, settings.webrtc_engine)}
              </div>
            </Field>
          </PanelSectionRow>
        </>
      )}

      {/* Settings - only when not streaming */}
      {!isLive && (
        <>
          <PanelSectionRow>
            <DropdownItem
              label="Method"
              layout="below"
              rgOptions={METHOD_OPTIONS}
              selectedOption={settings.stream_method ?? "mpegts"}
              onChange={async (opt: { data: string; label: string }) => {
                await setSetting("stream_method", opt.data);
                onSettingsRefresh();
              }}
            />
          </PanelSectionRow>

          {settings.stream_method === "webrtc" && (
            <PanelSectionRow>
              <DropdownItem
                label="Engine"
                layout="below"
                rgOptions={ENGINE_OPTIONS}
                selectedOption={settings.webrtc_engine ?? "rust"}
                onChange={async (opt: { data: string; label: string }) => {
                  await setSetting("webrtc_engine", opt.data);
                  onSettingsRefresh();
                }}
              />
            </PanelSectionRow>
          )}

          {settings.stream_method === "webrtc" && settings.webrtc_engine === "rust" && (
            <PanelSectionRow>
              <ToggleField
                label="Per-player streams (PartyDeck)"
                description="Viewers can watch each PartyDeck player's own screen, including anything personal in their game."
                checked={settings.per_player_streams ?? false}
                onChange={async (on: boolean) => {
                  await setSetting("per_player_streams", on);
                  onSettingsRefresh();
                }}
              />
            </PanelSectionRow>
          )}
        </>
      )}

      {/* These also change while streaming: applyLive passes them to the stream */}
      <>

          <PanelSectionRow>
            <DropdownItem
              label="Quality"
              layout="below"
              rgOptions={QUALITY_OPTIONS}
              selectedOption={settings.viewer_quality ?? "720p60"}
              onChange={async (opt: { data: string; label: string }) => {
                await setSetting("viewer_quality", opt.data);
                onSettingsRefresh();
                await applyLive();
              }}
            />
          </PanelSectionRow>

          <PanelSectionRow>
            <ToggleField
              label="Stream audio"
              description="Viewers hear what the Deck plays, voice chat included. They tap Unmute to hear it."
              checked={settings.audio ?? true}
              onChange={async (on: boolean) => {
                await setSetting("audio", on);
                onSettingsRefresh();
                await applyLive();
              }}
            />
          </PanelSectionRow>

          <PanelSectionRow>
            <ToggleField
              label="Keep awake while watched"
              description="The Deck won't sleep while someone is watching, not even from the power button. Stop streaming to let it sleep."
              checked={settings.keep_awake ?? true}
              onChange={async (on: boolean) => {
                await setSetting("keep_awake", on);
                onSettingsRefresh();
              }}
            />
          </PanelSectionRow>
      </>
    </>
  );
}
