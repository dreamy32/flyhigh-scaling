# Diagnostics

[FlyHigh Scaling](../README.md) / [Settings](settings.md) / **Diagnostics** / [How it works](how-it-works.md)

If a game or a video stutters, lags or something looks wrong, these tools show why. They live in
**Settings → Diagnostics** (the debug overlay stays in **Settings → Output**).

## Debug overlay

The **debug overlay** adds rows under the FPS counter:

| Row | Shows |
|---|---|
| mode | Current and requested multiplier, quality, content |
| fps | `in` captured, `new` unique, `gen` generated, `out` shown (plus `screen` when Uncapped) |
| size | Render size, network size and model, refresh rate |
| cost | Pair, in-between, output and copy times |
| delay | Pacer (the requested delay), present, screen |
| tail | Age and screen p95/p99 over the last 1024 frames |
| late | How late frames are and what the pacer did with them |
| pace | p95 and maximum frame interval, source rate |
| queue | `held`, `superseded`, `drops` |
| path | How frames reach the screen: through DWM or past it, on a hardware plane or by direct flip, with tearing or vsync |
| gpu / vram | This process and the whole GPU |
| rec | A diagnostics recording is running |

Warp, zones and late/busy rows appear when they apply. Under the rows are the last 96 frame times:
grey for normal frames, red for hitches.

## Record a session

**Record diagnostics** (**Settings → Diagnostics**, off by default) records how a session went, in a game or a
video. Turn it on, play, then stop the session (or turn recording off). Sessions under 10 seconds are
thrown away unless something failed. **Last recording → Show in folder** opens the zip, ready to attach to
a bug report.

| File | Contents |
|---|---|
| `session.json` | App and engine versions, source, capture adapter, generation settings, and this computer: Windows build, CPU, memory, GPUs and drivers, monitors, battery, GPU scheduling and related toggles |
| `seconds.csv` | The whole session second by second: frames, longest pauses, GPU and CPU load, video memory, free memory, whether the game was in front |
| `frames-*.csv` | The last ~15 minutes frame by frame (less if the size cap bites): when each frame came from the game, how long it took, when and how it went to the screen |
| `log.jsonl` | This session's log lines, with profile paths replaced by `~`; program names stay |

No picture, sound or key presses are recorded. The last 10 recordings are kept in
`%LOCALAPPDATA%\FlyHighScaling\recordings`. If the app crashed, the recording is packed on the next start.

## Diagnostic bundle

**Diagnostic bundle → Create bundle** (**Settings → Diagnostics**) makes one zip ready to attach to a
[GitHub issue](https://github.com/getflyhigh/FlyHigh-Scaling/issues/new) (**Report an issue** opens one). It holds:

| File | Contents |
|---|---|
| `manifest.json` | App and engine versions (expected and installed), whether recording is on, the selected GPU, this computer, and an inventory of the bundle — including anything missing, and why |
| `settings.json` | The settings, with folder paths reduced to program names, window titles removed and monitor device ids replaced by a count |
| `logs/` | The log's last two runs of the app |
| `recording/` | The newest recording, rebuilt with profile paths replaced by `~`, plus its `session.json` on its own |
| `gpu-costs.json` | This GPU's measured generation cost, when measured |
| `README.txt` | What is inside, in short |

No picture, sound or key presses are in the bundle either. Paths under a user profile folder are replaced
with `~`; program names the log mentions, and whatever follows `~` in a path, stay. The computer facts
(CPU, GPU, monitors, Windows build) are a fingerprint by design — they are what makes the bundle useful.
A recording that is still being written is not included: stop the session first, then create the bundle.
**Logs → Open folder** opens the log folder itself. The last 5 bundles are kept in
`%LOCALAPPDATA%\FlyHighScaling\diagnostics`.

To read a recording yourself:

```powershell
python scripts/read-recording.py FlyHighScaling_game_2026-12-17_14-32-05.zip
```

It prints a summary: the computer, fps and delay, and every hitch with its likely cause.

## Adapter warnings

If the engine GPU you picked is a different adapter than the one capturing, frames may pass through
system memory, which is slow; the app warns on Sources instead of doing it silently. With Engine GPU
set to Automatic there is no such warning. A hard warning means frames really are going through system
memory: pick the GPU the game runs on, or plug the monitor into it.

## Experimental: asynchronous duplicate check

`FLYHIGHSCALING_ASYNC_DEDUP=1` in the environment (set before starting the app, so before the session)
moves the repeated-frame check off the capture thread. It is off by default until it has been measured
on real hardware. The log event `capture.async_dedup` reports submitted/resolved/stalls; a bundle does
not record whether the flag was set, so say so in the issue if you used it.

## Where the app keeps its files

In `%LOCALAPPDATA%\FlyHighScaling`:

| Path | Contents |
|---|---|
| `settings.json` | Settings |
| `logs\flyhighscaling.jsonl` | Log, rotated at 1 MiB to `previous.jsonl` |
| `gpu-costs.json` | This GPU's measured generation cost |
| `recordings` | The last 10 diagnostics recordings |
| `diagnostics` | The last 5 diagnostic bundles |
| `tune` | FlyHigh's auto-tuning results |
