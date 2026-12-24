# Diagnostics

[FlyHigh Scaling](../README.md) / [Settings](settings.md) / **Diagnostics** / [How it works](how-it-works.md)

If a game or a video stutters or something looks wrong, these tools show why. The recording, the bundle, the log folder
and the developer options are in **Settings → Diagnostics**.

## Debug overlay

The **debug overlay** adds rows under the FPS counter:

| Row | Shows |
|---|---|
| mode | Current and requested multiplier, quality, content |
| fps | Captured / new / generated / on screen |
| size | Frame size, network size and model, measured refresh rate |
| cost | Pair, in-between, output and copy times |
| delay | Pacer, until output, display |
| late | How late frames are and what the pacer did with them |
| pace | p95 and maximum frame interval, source rate |
| queue | Queue, dropped, lost |
| path | How frames reach the screen: through DWM or past it, on a hardware plane or by direct flip, with tearing or vsync |
| gpu / vram | This process and the whole GPU |
| rec | A diagnostics recording is running |

Under the rows are the last ~100 frame times: grey for normal frames, red for hitches.

## Show borders

**Settings → Diagnostics → Developer options → Show borders** draws a border around what FlyHighScaling covers at this
moment, to see what it chose:

| Border | What it covers |
|---|---|
| Green | A video it found in a browser, with [Video only in browsers](settings.md#video-only-in-browsers-experimental) |
| Blue | A whole window or monitor, where it looks for no video |
| None | Nothing: what you see is the app itself |

In the **Preview window** the border is around the same part, in the picture of the whole window.

## Record a session

**Record diagnostics** (off by default) records how a game session went. Turn it on, play, then stop the session.
**Last recording → Show in folder** opens the zip (up to 10 MB), ready to attach to a bug report.

| File | Contents |
|---|---|
| `session.json` | GPU and driver, CPU, memory, monitors, the Windows settings that affect output (GPU scheduling, MPO, windowed-game optimisations), generation settings |
| `seconds.csv` | The whole session second by second: frames, longest pauses, GPU and CPU load, video memory, free memory, whether the game was in front |
| `frames-*.csv` | The last ~15 minutes frame by frame: when each frame came from the game, how long it took, when and how it went to the screen; captured and shown frames carry the captured frame's number |
| `log.jsonl` | This session's log, with a path in a user's folder starting with `~`; it names the programs whose windows covered the game |

No picture, sound or key presses are recorded. The last 10 recordings are kept in
`%LOCALAPPDATA%\FlyHighScaling\recordings`. If the app crashed, the recording is packed on the next start.

To read a recording yourself:

```powershell
python scripts/read-recording.py FlyHighScaling_game_2026-12-17_14-32-05.zip
```

It prints a summary: the computer, fps and delay, and every hitch with its likely cause.

## Diagnostic bundle

**Diagnostic bundle → Make** packs one zip to attach to an issue, with the 1, 3 or 5 newest recordings (as many as fit
in an attachment on GitHub); **Report an issue** opens a new one on GitHub.

| File | Contents |
|---|---|
| `manifest.json` | This computer's parts, the versions of FlyHighScaling and FlyHigh, the GPU in use, and what is missing from the bundle and why |
| `settings.json` | The settings: programs by their file name only, no window titles, monitors only counted |
| `logs/flyhighscaling.jsonl` | The log of this run and the one before it |
| `recording/` | The newest diagnostics recordings, when there are any |

No picture, sound or key presses. A path in a user's folder starts with `~` instead of `C:\Users\<name>`, and a folder
named like this account is written as `~` in any path; the folder and program names after it stay. A recording still
being written is left out: stop the session first. The last 5 bundles are kept.

## Where the app keeps its files

In `%LOCALAPPDATA%\FlyHighScaling`:

| Path | Contents |
|---|---|
| `settings.json` | Settings |
| `logs\flyhighscaling.jsonl` | Log, rotated at 1 MiB to `previous.jsonl`; **Logs → Open folder** opens it |
| `recordings` | The last 10 diagnostics recordings |
| `diagnostics` | The last 5 diagnostic bundles |
| `tune` | FlyHigh's auto-tuning results and the generation costs it measured on this GPU |
