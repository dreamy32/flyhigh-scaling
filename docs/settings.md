# Settings

[FlyHigh Scaling](../README.md) / **Settings** / [Diagnostics](diagnostics.md) / [How it works](how-it-works.md)

Every option in the app has a hint behind its **?**. This page has the same in one place.

- [Sources](#sources)
- [Generation](#generation)
- [Camera warp](#camera-warp-experimental)
- [Video only in browsers](#video-only-in-browsers-experimental)
- [Output and overlay](#output-and-overlay)
- [Discord status](#discord-status)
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
window instead; closing that window turns the setting off.

## Generation

**Settings → Generation** applies to every session. Output rate, Spread, Cap at refresh rate and Even frame pacing
change running sessions at once; the other settings make their streams anew.

**Preset** sets the whole page at once:

| | Default | Lowest latency | Balanced | Maximum quality |
|---|---|---|---|---|
| Quality | Normal | Fast | Normal | Maximum |
| Output rate | Auto, up to x8 | Auto, up to x2 | Auto, up to x8 | Auto, up to x8 |
| Spread | Auto | 50 % | 100 % | 100 % |
| Even frame pacing | Off | Off | On | On |

Changing anything by hand turns the preset into **Custom**.

| Setting | What it does |
|---|---|
| **Output rate** | **Auto**: as many frames as your GPU can make, up to **Up to** (x2–x32). **Fixed**: always the chosen multiplier. **Refresh rate**: the monitor's rate. **FPS**: a target frame rate. **Warp only**: no new frames, see [Camera warp](#camera-warp-experimental). |
| **Quality** | **Fast**: fewer lines (about a third of a 1080p frame's), with the light FlyHighFG2s model when Model is Auto. **Normal**: FlyHighFG2 on 480 lines. **Maximum**: motion is searched on a larger picture when the GPU has time for it. |
| **Render scale** | The size new frames are made at: **Auto**, 100, 75 or 50 % of the source. Auto picks the largest size that fits and follows the real cost while you play. |
| **Content** | **Game**: the lowest delay. **Video**: one frame of lookahead for an even pace. **Anime**: Video, plus re-timing of animation drawn on twos and threes. **Auto**: Video in browsers and video players, Game everywhere else. |
| **Model** | **FlyHighFG2**: the best picture. **FlyHighFG2s**: three times smaller, for weaker GPUs. **FlyHighFG**: the previous model. **Auto**: FlyHighFG2, or FlyHighFG2s where FlyHighFG2 does not fit. |
| **Blending** | Games: what a new frame shows where its two source frames disagree. **Regions**, **Pixels** or **Soft**. |
| **Motion path** | Games: **Curved** keeps the acceleration of the previous frames, **Straight** moves at one speed, **Auto** goes straight in fast mouse turns while Camera warp is on. |
| **Pattern repair** | Fixes repeating patterns such as fences and window grids. Off by default. |
| **GPU priority** | **Realtime** (the default) puts generation ahead of the game's work on the GPU, so new frames stay on time. When the game fills the GPU, this costs it FPS. **Normal** gives that FPS back: generation waits its turn, and new frames come a little later. |
| **GPU limit** | The most of the GPU's time generation may take, 10–90 %; the rest is left to the game. **Auto**: FlyHigh's own, 90 %. |
| **Spread** | Games: how much of a frame's time its new frames take. Lower shows the game's own frame sooner but bunches the new ones up. **Auto**: 85 % at a steady multiplier, nearly as even as 100 % with less delay. |
| **Cap at refresh rate** | No more frames than the monitor can show. A fixed multiplier is lowered when the game runs too fast for it. |
| **Even frame pacing** | Games: a game whose frame rate wanders is shown at an even pace, for about one game frame more delay. |
| **Protect static UI** | A HUD, logos and subtitles that stand still are not interpolated. |
| **Pin new HUD** | Games: a panel or message that has just appeared stays put while the world moves behind it. |
| **Protect crosshair** | Games: the crosshair is never interpolated. Its shape is found by itself after a few seconds of looking around. |
| **Camera warp** | Games, experimental: see below. |
| **Video only in browsers** | Experimental, off by default: see [below](#video-only-in-browsers-experimental). |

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
the mouse: the camera turns smoothly at the monitor's rate while the world moves at the game's.

## Video only in browsers *(experimental)*

Windows captures a browser's whole window as one picture, so a chat, a hover effect or a cursor in a text field counts
as a frame of the video, and the whole page gets the video's delay. With this on, unless Content is Game, FlyHigh finds
the video in the page and makes new frames for it alone:

- The output covers the video. The rest of the page stays the browser's own, without delay.
- A page without a video, a stopped video and a page that scrolls are left alone.
- With more than one video, the largest is used.
- On Windows 11 24H2 or newer the video is covered to the pixel, from what Windows says the browser painted. Older
  versions do not tell, and the edges are found to about a thirtieth of the window.
- The video goes to the screen on the monitor's refresh, without tearing, also with **G-Sync / FreeSync** or
  **Uncapped** on.

It is off by default, because it is not perfect. The video is found by its even pace, so it gets its new frames a
moment after it starts, and one faster than about half the monitor's rate may not be found.

## Output and overlay

**Settings → Output** holds the FPS counter, its smoothness line and the debug overlay (corner, size, colour,
background), **G-Sync / FreeSync**, **Uncapped** and **Preview window**. **Record diagnostics** and the diagnostic
bundle are in **Settings → Diagnostics**, see [Diagnostics](diagnostics.md).

The counter shows the source's frame rate, the output's and the delay, for example `30 / 120 / 94 ms`. Both rates are
averages of the last two seconds, so a short stutter in a video shows as `28 / 118` or the like for that long.
**Smoothness** adds a line under it, about the same two seconds:

- **Motion like 108 fps** is the average frame rate with each picture counted for as long as it stays on the screen.
  It is the output's own rate when all of them stay equally long. 120 fps on a 144 Hz monitor cannot: every fifth
  picture stays for two refreshes. 144 fps can, and so can 120 fps on a 120 Hz monitor.
- **Longest pause** is the longest that one picture stayed.

**Uncapped** sends every new frame to the screen as soon as it is ready, without waiting for a refresh. It works only
where the output skips DWM composition (a hardware plane or direct flip). The picture tears, but the delay is lower.
The counter then shows both what reaches the screen and everything made, for example `60 / 240 of 960 / 14 ms`.

If the whole GPU stays above 95 % for two seconds, a red **GPU 99%** appears next to the counter: generation has no
time left, so cap the game's fps.

## Discord status

Your Discord profile shows FlyHighScaling while it is open, with the FPS while
generation runs. The game's name is never sent. To turn it off:
**Settings → Interface → Discord status**.

## Hotkeys

| Default hotkey | Action |
|---|---|
| Ctrl+Alt+F10 | Start / stop |
| Ctrl+Alt+F11 | FPS counter |

More actions (debug overlay, more or fewer frames on the fly, show or hide the window) can be set in
**Settings → Shortcut**: click a row and press the keys. Esc cancels, Backspace clears.

In the window itself, Tab and Shift+Tab move between the controls, Enter or Space presses the one with the ring, and
Esc closes an open menu or dialog.
