// Headless Chrome probe for the Rust engine (tests/e2e/rust_engine.sh).
//
// Opens the engine's viewer page at #all, checks that every stream plays
// (frames decoded > 0, 0 packets lost, <video> has a picture), then switches
// to #p1 and checks that the engine dropped the screen viewer (the page's
// DELETE reached it) while p1 keeps playing. Prints the numbers as JSON.
//
// Talks to Chrome over the DevTools protocol with Node's built-in WebSocket
// (Node 22+); no npm packages. Reads the page's own `conns` map (server/viewer.html).
//
// usage: node probe.mjs --base http://127.0.0.1:7781 --chrome <path> [--streams screen,p1]

import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const args = Object.fromEntries(
  process.argv.slice(2).reduce((acc, a, i, all) => (a.startsWith("--") ? [...acc, [a.slice(2), all[i + 1]]] : acc), []),
);
const base = args.base ?? "http://127.0.0.1:7781";
const chromePath = args.chrome ?? "google-chrome";
const names = (args.streams ?? "screen,p1").split(",");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function until(what, fn, timeoutMs) {
  const end = Date.now() + timeoutMs;
  let last;
  while (Date.now() < end) {
    last = await fn();
    if (last.ok) return last;
    await sleep(250);
  }
  throw new Error(`timed out waiting for ${what}: ${JSON.stringify(last)}`);
}

async function apiStreams() {
  const res = await fetch(`${base}/api/streams`);
  return Object.fromEntries((await res.json()).streams.map((s) => [s.name, s]));
}

// ── Chrome ──
const profile = mkdtempSync(join(tmpdir(), "prysm-probe-"));
const chromeArgs = [
  "--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`,
  "--no-first-run", "--no-default-browser-check", "--disable-extensions",
  "--autoplay-policy=no-user-gesture-required", "--mute-audio", "about:blank",
];
if (process.platform === "linux") chromeArgs.unshift("--no-sandbox"); // CI runners
const chrome = spawn(chromePath, chromeArgs, { stdio: "ignore" });
const cleanup = () => {
  try { chrome.kill("SIGKILL"); } catch {}
  try { rmSync(profile, { recursive: true, force: true }); } catch {}
};
process.on("exit", cleanup);

async function devtoolsPort() {
  const r = await until("Chrome's DevToolsActivePort", async () => {
    try {
      return { ok: true, port: readFileSync(join(profile, "DevToolsActivePort"), "utf8").split("\n")[0] };
    } catch { return { ok: false }; }
  }, 15000);
  return r.port;
}

function cdp(wsUrl) {
  const ws = new WebSocket(wsUrl);
  let id = 0;
  const pending = new Map();
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      msg.error ? reject(new Error(msg.error.message)) : resolve(msg.result);
    }
  };
  const ready = new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = reject; });
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const n = ++id;
    pending.set(n, { resolve, reject });
    ws.send(JSON.stringify({ id: n, method, params }));
  });
  return { ready, send, close: () => ws.close() };
}

// Per visible stream: what the page's RTCPeerConnection and <video> report.
const SAMPLE = `(async () => {
  const out = {};
  for (const [name, c] of conns) {
    const r = {frames: 0, lost: 0, packets: 0, width: c.video.videoWidth, height: c.video.videoHeight,
               readyState: c.video.readyState, paused: c.video.paused, state: c.pc ? c.pc.connectionState : "none"};
    if (c.pc) (await c.pc.getStats()).forEach((s) => {
      if (s.type === "inbound-rtp" && s.kind === "video") {
        r.frames = s.framesDecoded || 0; r.lost = s.packetsLost || 0; r.packets = s.packetsReceived || 0;
      }
    });
    out[name] = r;
  }
  return JSON.stringify(out);
})()`;

let exitCode = 1;
try {
  const port = await devtoolsPort();
  const targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
  const page = targets.find((t) => t.type === "page");
  const tab = cdp(page.webSocketDebuggerUrl);
  await tab.ready;
  const evaluate = async (expression) =>
    (await tab.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true })).result.value;
  const sample = async () => JSON.parse((await evaluate(SAMPLE)) ?? "{}");

  await tab.send("Page.navigate", { url: `${base}/#all` });

  // 1. Grid: every stream decodes frames.
  await until("all tiles decoding", async () => {
    try {
      const s = await sample();
      return { ok: names.every((n) => s[n]?.frames > 0 && s[n]?.width > 0), s };
    } catch (e) { return { ok: false, error: String(e) }; }
  }, 30000);
  await sleep(5000); // let it play, then measure
  const grid = await sample();
  const gridApi = await apiStreams();
  const result = { grid: {}, switch: {} };
  for (const n of names) {
    result.grid[n] = { ...grid[n], viewers: gridApi[n]?.viewers };
  }

  // 2. Switch to #p1: the screen session must be DELETEd, p1 keeps playing.
  await evaluate(`location.hash = "#p1"`);
  const after = await until("screen viewer count back to 0", async () => {
    const api = await apiStreams();
    return { ok: api.screen?.viewers === 0, api };
  }, 10000);
  await sleep(2000);
  const single = await sample();
  result.switch = {
    screen_viewers: after.api.screen?.viewers,
    p1_viewers: after.api.p1?.viewers,
    tiles: Object.keys(single),
    p1_frames_before: grid.p1?.frames,
    p1_frames_after: single.p1?.frames,
  };
  tab.close();

  const failures = [];
  for (const n of names) {
    const g = result.grid[n];
    if (!(g.frames > 0)) failures.push(`${n}: no frames decoded`);
    if (g.lost !== 0) failures.push(`${n}: ${g.lost} packets lost`);
    if (!(g.width > 0) || g.readyState < 2) failures.push(`${n}: <video> has no picture`);
    if (g.viewers !== 1) failures.push(`${n}: engine counts ${g.viewers} viewers, expected 1`);
  }
  if (result.switch.screen_viewers !== 0) failures.push("screen session not freed after switching to #p1");
  if (result.switch.p1_viewers !== 1) failures.push(`p1 viewers ${result.switch.p1_viewers} after the switch, expected 1`);
  if (!(result.switch.p1_frames_after > result.switch.p1_frames_before)) failures.push("p1 stopped playing after the switch");

  console.log(JSON.stringify(result, null, 2));
  if (failures.length) {
    console.error("FAIL:\n  " + failures.join("\n  "));
  } else {
    console.log("PASS");
    exitCode = 0;
  }
} catch (e) {
  console.error("FAIL:", e.message);
} finally {
  cleanup();
  process.exit(exitCode);
}
