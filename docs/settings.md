# Settings

[FlyHigh Scaling](../README.md) / **Settings** / [Diagnostics](diagnostics.md) / [How it works](how-it-works.md)

Most options in the app have a hint behind their **?**. This page collects the settings in one place.
Settings has seven tabs: Engine, Generation, Output, Diagnostics, Interface, Shortcut and About.
Most Generation options live behind **Advanced**, closed by default.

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
  GPU limit, Protect crosshair, Camera warp, Game field of view and New frames follow the mouse. Each is either
  **As in Settings** or its own value. **GPU limit** caps how much GPU time generation may take (**Auto** is 60 %
  in games, 75 % in video; or 10–90 %), so the rest is left to the game.
- **Monitors.** Pick one or more displays; each gets its own capture and output, and can have its own Output rate.

The result is drawn over the source, and clicks go through to it. With **Preview window** on, it shows in a separate
window instead.

## Generation

**Settings → Generation** applies to every session. Some settings apply live (Output rate, Spread, Cap at
refresh rate, GPU limit), most rebuild generation, and entering or leaving Warp only restarts the session.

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

Changing most things by hand turns the preset into **Custom**. **Camera warp**, its field of view, New frames
follow the mouse, Warp only and per-app settings are not part of a preset: they stay as you set them, and warp
is off unless you turn it on. Lowest latency in Warp only keeps Warp only instead of Fixed x2.

| Setting | What it does |
|---|---|
| **Output rate** | **Auto**: as many frames as your GPU can make, up to **Up to** (x2–x32). **Fixed**: always the chosen multiplier. **Refresh rate**: the monitor's rate. **FPS**: a target frame rate. **Warp only**: no new frames, see [Camera warp](#camera-warp-experimental). |
| **Quality** | How much GPU time each new frame gets: the size motion is searched at, scaled to the frame. **Fast** is the smallest, **Maximum** the largest; the model itself is the Model setting below. |
| **Render scale** | The size new frames are made at: **Auto**, 100, 75 or 50 % of the source. Auto budgets the pair and every in-between with headroom (down to 35 or 25 % on a slow GPU) and follows the real cost while you play. |
| **Content** | **Game**: the lowest delay. **Video**: one frame of lookahead and a delay floor for an even pace, about 100 ms later in all. **Anime**: Video, plus re-timing of animation drawn on twos and threes. **Auto**: Video in known browsers and video players, Game everywhere else, whenever a browser fills the monitor, and for whole-monitor capture. |
| **Model** | **FlyHighFG2**: the best picture. **FlyHighFG2s**: the light model, for weaker GPUs. **FlyHighFG**: the previous model. **Auto**: FlyHighFG2, or FlyHighFG2s where FlyHighFG2 does not fit; Fast quality and Warp only always use the light model. |
| **Blending** | Games: what a new frame shows where its two source frames disagree. **Regions**, **Pixels** or **Soft**. |
| **Motion path** | Games: **Curved** keeps the acceleration of the previous frames, **Straight** moves at one speed, **Auto** goes straight in fast mouse turns while Camera warp is on. |
| **Pattern repair** | Fixes repeating patterns such as fences and window grids. **Off** (default), **Safe** only where the motion clearly jumped by a pattern's step, **Strong** more of them. |
| **GPU priority** | **Realtime** puts generation ahead of everything on the GPU, **High** ahead of ordinary programs, **Auto** starts at Realtime and drops to High when nothing else keeps the GPU busy. Warp only is always Realtime. |
| **Spread** | Games: how much of a frame's time its new frames take. Lower shows the game's own frame sooner. **Auto** is 50 % for games. Video and Anime always spread over the whole frame time. |
| **Cap at refresh rate** | No more frames than the monitor can show. **Uncapped** overrides it while it is on. |
| **Even frame pacing** | Games: frames wait up to one refresh so they go out at an even rhythm. |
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
- It calibrates itself while you turn. The crosshair, the HUD and the weapon in hand do not turn.
  Until it has calibrated, and whenever the game loses focus or shows the cursor, frames go out unturned.
- Only camera turns are corrected; the player and other objects move as they did. Games with mouse acceleration may
  not calibrate, and then warp stays off.
- Set **Game field of view** to the game's horizontal FOV at 16:9. Minecraft's 90 is 120 here.
- **New frames follow the mouse** draws each new frame from the camera the mouse had at that moment. It helps below
  about 40 fps.

**Warp only** (an Output rate) makes no new frames at all. On every refresh it shows the game's newest frame, turned by
the mouse: the camera turns smoothly at the monitor's rate while the world moves at the game's. The field of view
(90, 103, 106 or 120°) is on the Generation page in this mode.

## Output and overlay

**Settings → Output** holds the FPS counter and the debug overlay (corner, size, colour, background),
**G-Sync / FreeSync**, **Uncapped** and **Preview window**.

**Uncapped** sends every new frame to the screen as soon as it is ready, without waiting for a refresh, and
generation is uncapped with it whatever Cap at refresh rate says. It works only where the output skips DWM
composition (a hardware plane or direct flip); G-Sync / FreeSync off, Uncapped on still asks for tearing.
The picture tears, but the delay is lower.
The counter then shows both what reaches the screen and everything made, for example `60 / 240 of 960 / 14 ms`.

If the whole GPU stays above 95 % for two seconds, a red **GPU** percentage appears next to the counter:
generation has no time left, so cap the game's fps.

## Diagnostics

**Settings → Diagnostics** is for lag or stutter in a game or a video. **Record diagnostics** writes down how a
session went (frame timings and load, never the picture, sound or keys); when the session stops it becomes one
zip, under **Last recording → Show in folder**. **Diagnostic bundle → Create bundle** packs the settings, the
logs, the last recording and this computer's parts into one zip to attach to a bug report, with folder paths
reduced to program names and profile paths replaced with ~. **Logs → Open folder** opens the log folder, and
**Report an issue** opens a new GitHub issue. See [Diagnostics](diagnostics.md) for what is inside.

## Hotkeys

| Default hotkey | Action |
|---|---|
| Ctrl+Alt+F10 | Start / stop |
| Ctrl+Alt+F11 | FPS counter |

More actions (debug overlay, more or fewer frames on the fly, show or hide the window) can be set in
**Settings → Shortcut**: click a row and press the keys. Esc cancels, Backspace clears. A binding needs
Ctrl, Alt or Win, or an F key. More/fewer frames does nothing in Refresh rate and Warp only.
