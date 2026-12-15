/**
 * Typed wrappers around Prysm's Python backend.
 * Each callable maps to an `async def` on the Plugin class in main.py.
 */

import { callable } from "@decky/api";

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

export type StreamMode = "discord" | "viewer" | "idle";

/** One way to open the viewer: the local network, Tailscale or NetBird. */
export interface ViewerAddress {
  label: string;
  url: string;
  /** Same port by DNS name (MagicDNS, NetBird), "" when unknown. */
  name_url: string;
}

export interface PrysmStatus {
  mode: StreamMode;
  viewer_url: string;
  /** Local network first, then Tailscale and NetBird; empty when idle. */
  viewer_urls: ViewerAddress[];
  discord_running: boolean;
  discord_ipc: boolean;
  /** Sleep is blocked because someone is watching (keep_awake). */
  awake: boolean;
}

/** Allowed values are checked by SCHEMA in py_modules/prysm/settings.py. */
export interface PrysmSettings {
  stream_method: "mpegts" | "webrtc";
  webrtc_engine: "rust" | "mediamtx";
  per_player_streams: boolean;
  /** Block sleep while someone watches; the power button waits too. */
  keep_awake: boolean;
  /** The device's sound on the screen stream (games and voice chat). */
  audio: boolean;
  viewer_quality: string;
  preferred_client: "vesktop" | "discord";
}

export interface ActionResult {
  success: boolean;
  error?: string;
  url?: string;
  data?: Record<string, unknown>;
}

export interface StreamStats {
  clients: number;
  total_bytes: number;
  capture_alive: boolean;
  players?: number; // Rust engine with per-player streams
  quality: string;
  method: string;
}

// ---------------------------------------------------------------------------
// Backend callables
// ---------------------------------------------------------------------------

export const getStatus = callable<[], PrysmStatus>("get_status");
export const getSettings = callable<[], PrysmSettings>("get_settings");
export const setSetting = callable<[keyof PrysmSettings, string | boolean], void>("set_setting");

// Streaming to browsers
export const viewerStart = callable<[], ActionResult>("viewer_start");
export const viewerStop = callable<[], ActionResult>("viewer_stop");
/** Apply changed settings to a live stream (Quality, Stream audio). */
export const viewerApply = callable<[], ActionResult>("viewer_apply");
export const getStreamStats = callable<[], StreamStats>("get_stream_stats");

// Discord Go Live
export const discordLaunch = callable<[], ActionResult>("discord_launch");
export const discordGetVoice = callable<[], ActionResult>("discord_get_voice");
export const discordGoLive = callable<[], ActionResult>("discord_go_live");
export const discordStopLive = callable<[], ActionResult>("discord_stop_live");
