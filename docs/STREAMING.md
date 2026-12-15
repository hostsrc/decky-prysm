# Choosing how Prysm streams

Prysm can send your screen to a browser in three ways. This guide helps you pick one, and says what to try
when something doesn't work.

## The short answer

Use **Method: WebRTC** with **Engine: Rust (default)**. It has the shortest delay, plays several streams at
once, and is the only engine that can show each PartyDeck player separately.

If the picture doesn't appear, try in this order:
1. **Engine: MediaMTX (fallback)**
2. **Method: MPEG-TS**

## Where to change it

1. Press **`...`** (QAM) and open **Prysm**.
2. **Method:** WebRTC or MPEG-TS.
3. **Engine:** only shown for WebRTC. Choose Rust (default) or MediaMTX (fallback).
4. **Quality:** see [Quality presets](#quality-presets) below.
5. Tap **Start Streaming**.

**Quality**, **Stream audio** and **Keep awake while watched** can change while streaming. With WebRTC, a quality
change keeps viewers connected; the picture switches at the next keyframe, within 2 seconds. With MPEG-TS, or for
Stream audio, the stream restarts and viewer pages reconnect by themselves. Method and Engine change only while
stopped. Your choices are saved,
including after Prysm updates. New installs start with WebRTC's engine set to Rust. An install that saved MediaMTX
earlier keeps it until you change it.

## The options side by side

Measured on a Steam Deck OLED at 720p60 (December 2026), watching in a laptop browser over 5 GHz Wi-Fi. "Browser
buffer" is how much video the browser holds before showing it. It is part of the delay, not the full time from
the Deck's screen to yours, which hasn't been measured.

| | WebRTC + Rust (default) | WebRTC + MediaMTX (fallback) | MPEG-TS |
|---|---|---|---|
| Browser buffer | 10–25 ms | 14–25 ms | 0.1–0.4 s |
| Frames per second reached | 59.6 at 60, 89.4 at 90 | 60 at 60, 89.3 at 90 | 59.8 at 60, 89.5 at 90 |
| Lost packets | 0 | 0 | none possible (TCP), but stalls if the network can't keep up |
| Frames the page dropped (10 s) | 10 | 121 | 8 |
| Several streams (screen + players) | yes, including PartyDeck per-player | screen only | screen only |
| What runs on the device | one 5.7 MB program | MediaMTX (31 MB) + a Python relay | a Python server |
| Ports | TCP 7770, UDP 18189 | TCP 7770, UDP 18189 | TCP 7770 |

All three use the same quality presets and the same encoder settings.

## When to use which

**WebRTC + Rust (default)** suits almost everyone. It's the lightest on the device, has the least delay, and
handles several viewers and PartyDeck players at once.

**WebRTC + MediaMTX (fallback)** gives the same kind of stream from a different program. Pick it if the Rust
engine misbehaves on your device: the page stays black after a few seconds, or it won't connect. It can't do
per-player streams; the toggle only appears with Rust.

**MPEG-TS** uses an ordinary web connection instead of WebRTC. Use it when WebRTC can't get through:
- some school, work or hotel networks block it;
- some older smart-TV browsers don't support it;
- a network loses so many packets that WebRTC breaks up.

It is always a few hundred milliseconds behind, and shows only the whole screen.

## Quality presets

Every preset sends a variable bitrate: calm scenes use less, and fast action may peak at 1.5 times the
average. A keyframe comes every 2 seconds on WebRTC and every second on MPEG-TS (its browser player needs
that), so a new viewer may wait that long for the first picture.

| Preset | Average | Peak | Good for |
|---|---|---|---|
| 480p30 | 3 Mbit/s | 4.5 | weak Wi-Fi, watching over a VPN |
| 720p30 | 7 | 10.5 | calm games, slower networks |
| **720p60** (default) | 12 | 18 | most games on a Steam Deck |
| 720p90 | 16 | 24 | Steam Deck OLED (90 Hz screen) |
| 720p120 | 20 | 30 | a 120 Hz display |
| 1080p30 / 60 / 90 / 120 | 12 / 20 / 28 / 35 | 1.5× | Steam Machine on a TV |
| 1440p60 | 32 | 48 | Steam Machine on a 1440p screen |
| Native 60fps | 40 | 60 | the screen's own size |

How to choose:
- **Frame rate:** 90 and 120 only help if the device's screen refreshes that fast. The LCD Steam Deck runs at 60 Hz
  and the OLED at up to 90 Hz. On a slower screen, the extra frames are copies.
- **Size:** the stream never gets bigger than the screen. A Steam Deck (1280×800) gets the same picture from 1080p as
  from Native.
- **Network:** 5 GHz Wi-Fi handles every preset. Over a VPN from outside your home, your home upload speed is the
  limit: try 720p30 or 480p30 if the picture stutters.

## Sound

With **Stream audio** on (the default), viewers hear what the Deck plays: the game, music, and voice chat too.
It follows the active output, so it works with the speakers, headphones or a TV over HDMI. Browsers start every
stream muted; viewers tap **Unmute** once. The screen stream carries the sound (Opus over WebRTC, AAC over
MPEG-TS); per-player PartyDeck streams are video only, because all players share one output.

## Streaming and recording (OBS, Twitch, YouTube)

Prysm gets the Deck's picture and sound to your PC; OBS on the PC does the rest (scenes, overlays, Twitch or
YouTube). Pick one:

**OBS Browser Source** (any method, simplest):
1. In Prysm, start streaming.
2. In OBS, add a **Browser** source with the URL `http://<deck-ip>:7770/?clean`. `?clean` shows only the video,
   with no buttons, and plays the sound right away.
3. Tick **Control audio via OBS**: the sound then gets its own fader in the OBS mixer instead of playing through
   the PC's speakers.
4. Set the size to the stream's, or the picture gets black bars. A Steam Deck's screen is 16:10:

   | Prysm quality | Browser Source size on a Steam Deck |
   |---|---|
   | 720p | 1152 × 720 |
   | 1080p, 1440p or Native | 1280 × 800 |
   | 480p | 768 × 480 |

   On a 16:9 canvas, use `http://<deck-ip>:7770/?clean&fill` with a 16:9 size (1280×720 or 1920×1080) instead: it
   fills the frame by cropping a little off the Deck's top and bottom. A Steam Machine on a 16:9 TV fits 16:9 sizes
   as they are.

For one PartyDeck player, use `?clean#p1`, `?clean#p2` and so on (video only).

**Link options.** Add them to the viewer link, joined with `&`, for example
`http://<deck-ip>:7770/?clean&fit=cover&pos=bottom`:

| Option | What it does |
|---|---|
| `clean` | Only the video: no buttons or labels, and sound on where the browser allows it (OBS does) |
| `fit=contain` | The whole picture, with bars where its shape doesn't match (the default) |
| `fit=cover` (or `fill`) | Fills the frame, cropping the edges that don't fit |
| `fit=stretch` | Fills the frame, stretching the picture to its shape |
| `pos=top`, `pos=bottom` | With `fit=cover`: which part to keep. `pos=bottom` keeps the game and drops Steam's top bar |
| `bg=transparent` | The bars are see-through, so your OBS scene shows behind them |
| `muted` | Starts muted, even with `clean` |
| `#p1`, `#p2`, … | One PartyDeck player instead of the whole screen (video only) |

**OBS Media Source** (Method: MPEG-TS): add a **Media Source**, untick **Local File**, and set **Input** to
`http://<deck-ip>:7770/stream`. OBS then reads the video and sound directly, without a browser, a few hundred
milliseconds behind.

**Record without OBS** (Method: MPEG-TS): on the PC, run
`ffmpeg -i http://<deck-ip>:7770/stream -c copy gameplay.mkv` and press `q` to stop. The file has the Deck's own
H.264 video and AAC sound, with no re-encoding.

What we tested (December 2026): the Browser Source in OBS 32.2 on Windows with a Steam Deck (live picture; a
1280×720 source shows the 16:10 Deck picture with side bars, hence the sizes above); the `?clean` page with
sound in Chrome; the `ffmpeg` recording, with video and sound. The OBS Media Source wasn't tested yet; reports are
welcome.

For recording only, Steam's own **Game Recording** (Steam settings) also works, with sound, and needs no PC.

## Keeping the Deck awake

Steam puts the Deck to sleep after its idle time, and viewers would lose the picture. With **Keep awake while
watched** (on by default), Prysm pauses sleep while at least one viewer is connected; the QAM then shows
**Sleep: Paused**. Nobody watching: the Deck sleeps as usual. While paused, the power button can't put the Deck to
sleep either: stop streaming first, or turn the toggle off.

## Watching on another network

Prysm has no password, so never forward its ports on your router. Use Tailscale or NetBird instead. While
streaming, the QAM shows a link for each of them; see
[the README](../README.md#watching-from-outside-your-home-tailscale-netbird).

## Troubleshooting

| What you see | What to try |
|---|---|
| WebRTC page stays black for a moment | Wait 2 seconds for the first keyframe |
| WebRTC page stays black or never connects | Check UDP 18189 isn't blocked. Switch Engine to MediaMTX, then Method to MPEG-TS |
| "Port 7770 is already in use" | Something left over from a crash. Restart Decky Loader, or the device |
| The page doesn't open at all | Use the URL from the QAM, from a device on the same network (or the VPN). Check TCP 7770 isn't blocked |
| Picture stutters or blocks up | Choose a lower preset, or move to 5 GHz Wi-Fi |
| No sound | Tap **Unmute** in the viewer. Check **Stream audio** is on and something is playing on the Deck |
| "Stream server did not start" | Update Prysm (fixed in #18), then restart Decky Loader |

When reporting a problem, attach the logs from `/tmp/prysm/` on the device. They are cleared at reboot:

| Method | Logs |
|---|---|
| WebRTC + Rust | `engine.log`, `ffmpeg_webrtc.log`; with per-player streams also `pwcapture-p1.log`, `ffmpeg-p1.log` and so on, one pair per player |
| WebRTC + MediaMTX | `mediamtx.log`, `viewer.log`, `ffmpeg_rtsp.log` |
| MPEG-TS | `server.log`, `ffmpeg.log` |
