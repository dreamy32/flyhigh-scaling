# Settings

[FlyHigh Scaling](../README.md) / **Settings** / [Diagnostics](diagnostics.md) / [How it works](how-it-works.md)

Every option in the app has a hint behind its **?**. This page has the same in one place.

- [Sources](#sources)
- [Generation](#generation)
- [Camera warp](#camera-warp-experimental)
- [Output and overlay](#output-and-overlay)
- [Diagnostics](#diagnostics)
- [Hotkeys](#hotkeys)

## Sources

- **Applications.** Press **+ Add** to add a running app or browse for its `.exe`. Each monitor runs one visible
  window from the list at a time, and the focused one wins: generation follows the window you switch to. An app is
  found by its exe name from any folder, or by its window title (**Match by → Window title**).
- **Per-app settings.** The options button on an app's row opens its own Output rate, Quality, Render scale, Content,
  GPU limit, Protect crosshair and Camera warp. Each is either **As in Settings** or its own value. **GPU limit** caps
  how much GPU time generation may take (10–90 %), so the rest is left to the game.
- **Monitors.** Pick one or more displays; each gets its own capture and output.

The result is drawn over the source, and clicks go through to it. With **Preview window** on, it shows in a separate
window instead.

## Generation

**Settings → Generation** applies to every session. Running sessions restart when a setting changes.

**Preset** sets the whole page at once:

| | Default | Lowest latency | Balanced | Maximum quality |
|---|---|---|---|---|
| Quality | Normal | Fast | Normal | Maximum |
| Output rate | Auto, up to x4 | Fixed x2 | Auto, up to x8 | Auto, up to x8 |
| Spread | Auto (50 %) | 25 % | 100 % | 100 % |
| Even frame pacing | Off | Off | On | On |
| Content | Auto | Game | Auto | Auto |
| GPU priority | Auto | Realtime | Auto | Auto |
| Render scale | Auto | Auto | Auto | 100 % |

Changing anything by hand turns the preset into **Custom**. **Camera warp** is not part of a preset:
it stays as you set it, and it is off unless you turn it on.

| Setting | What it does |
|---|---|
| **Output rate** | **Auto**: as many frames as your GPU can make, up to **Up to** (x2–x32). **Fixed**: always the chosen multiplier. **Refresh rate**: the monitor's rate. **FPS**: a target frame rate. **Warp only**: no new frames, see [Camera warp](#camera-warp-experimental). |
| **Quality** | **Fast**: the light FlyHighFG2s model on a third of the frame's lines. **Normal**: FlyHighFG2 on 480 lines. **Maximum**: motion is searched on a larger picture when the GPU has time for it. |
| **Render scale** | The size new frames are made at: **Auto**, 100, 75 or 50 % of the source. Auto picks the largest size that fits and follows the real cost while you play. |
| **Content** | **Game**: the lowest delay. **Video**: one frame of lookahead for an even pace. **Anime**: Video, plus re-timing of animation drawn on twos and threes. **Auto**: Video in browsers and video players, Game everywhere else and whenever a browser fills the monitor. |
| **Model** | **FlyHighFG2**: the best picture. **FlyHighFG2s**: three times smaller, for weaker GPUs. **FlyHighFG**: the previous model. **Auto**: FlyHighFG2, or FlyHighFG2s where FlyHighFG2 does not fit. |
| **Blending** | Games: what a new frame shows where its two source frames disagree. **Regions**, **Pixels** or **Soft**. |
| **Motion path** | Games: **Curved** keeps the acceleration of the previous frames, **Straight** moves at one speed, **Auto** goes straight in fast mouse turns while Camera warp is on. |
| **Pattern repair** | Fixes repeating patterns such as fences and window grids. Off by default. |
| **GPU priority** | **Realtime** puts generation ahead of everything on the GPU, **High** ahead of ordinary programs, **Auto** switches to Realtime while another program keeps the GPU busy. |
| **Spread** | Games: how much of a frame's time its new frames take. Lower shows the game's own frame sooner. **Auto** is 50 % for games. |
| **Cap at refresh rate** | No more frames than the monitor can show. |
| **Even frame pacing** | Frames wait up to one refresh so they go out at an even rhythm. |
| **Protect static UI** | A HUD, logos and subtitles that stand still are not interpolated. |
| **Pin new HUD** | Games: a panel or message that has just appeared stays put while the world moves behind it. |
| **Protect crosshair** | Games: the crosshair is never interpolated. Its shape is found by itself after a few seconds of looking around. |
| **Camera warp** | Games, experimental: see below. |

Repeated frames are skipped at capture: a 30 fps video on a 240 Hz monitor is interpolated from its 30 unique frames.
When a whole monitor is captured, the largest area that changes as one sets the pace, so an animation next to the game
does not count as the game's frames.

## Camera warp *(experimental)*

Before each frame is shown, FlyHigh turns it by the mouse movement made after the game drew it. The camera answers the
mouse almost at once, even though the picture itself comes with the interpolation delay.

- The mouse is read through Raw Input: movement only, no clicks and no keys.
- Warp works only while the game has the focus and hides the cursor. Menus, maps and the desktop are left alone.
- It calibrates itself in about two seconds of turning. The crosshair, the HUD and the weapon in hand do not turn.
- Only camera turns are corrected; the player and other objects move as they did. Games with mouse acceleration may
  not calibrate, and then warp stays off.
- Set **Game field of view** to the game's horizontal FOV at 16:9. Minecraft's 90 is 120 here.
- **New frames follow the mouse** draws each new frame from the camera the mouse had at that moment. It helps below
  about 40 fps.

**Warp only** (an Output rate) makes no new frames at all. On every refresh it shows the game's newest frame, turned by
the mouse: the camera turns smoothly at the monitor's rate while the world moves at the game's. A camera turn reaches
the screen in about 7 ms.

## Output and overlay

**Settings → Output** holds the FPS counter and the debug overlay (corner, size, colour, background),
**G-Sync / FreeSync**, **Uncapped** and **Preview window**.

**Uncapped** sends every new frame to the screen as soon as it is ready, without waiting for a refresh. It works only
where the output skips DWM composition (a hardware plane or direct flip). The picture tears, but the delay is lower.
The counter then shows both what reaches the screen and everything made, for example `60 / 240 of 960 / 14 ms`.

If the whole GPU stays above 95 % for two seconds, a red **GPU 99%** appears next to the counter: generation has no
time left, so cap the game's fps.

## Diagnostics

**Settings → Diagnostics** is for lag or stutter in a game or a video. **Record diagnostics** writes down how a
session went (frame timings and load, never the picture, sound or keys); when the session stops it becomes one
zip, under **Last recording → Show in folder**. **Diagnostic bundle → Create bundle** packs the settings, the
logs, the last recording and this computer's parts into one zip to attach to a bug report, with folder paths
reduced to program names and your account name taken out. **Logs → Open folder** opens the log folder, and
**Report an issue** opens a new GitHub issue. See [Diagnostics](diagnostics.md) for what is inside.

## Hotkeys

| Default hotkey | Action |
|---|---|
| Ctrl+Alt+F10 | Start / stop |
| Ctrl+Alt+F11 | FPS counter |

More actions (debug overlay, more or fewer frames on the fly, show or hide the window) can be set in
**Settings → Shortcut**: click a row and press the keys. Esc cancels, Backspace clears.
