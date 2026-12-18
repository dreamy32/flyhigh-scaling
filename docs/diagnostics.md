# Diagnostics

[FlyHigh Scaling](../README.md) / [Settings](settings.md) / **Diagnostics** / [How it works](how-it-works.md)

If a game stutters or something looks wrong, these two tools show why.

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

## Record a session

**Record diagnostics** (**Settings → Output**, off by default) records how a game session went. Turn it on, play, then
stop the session. **Last recording → Show in folder** opens the zip (up to 10 MB), ready to attach to a bug report.

| File | Contents |
|---|---|
| `session.json` | GPU and driver, CPU, memory, monitors, the Windows settings that affect output (GPU scheduling, MPO, windowed-game optimisations), generation settings |
| `seconds.csv` | The whole session second by second: frames, longest pauses, GPU and CPU load, video memory, free memory, whether the game was in front |
| `frames-*.csv` | The last ~15 minutes frame by frame: when each frame came from the game, how long it took, when and how it went to the screen |
| `log.jsonl` | This session's log, without the account name |

No picture, sound or key presses are recorded. The last 10 recordings are kept in
`%LOCALAPPDATA%\FlyHighScaling\recordings`. If the app crashed, the recording is packed on the next start.

To read a recording yourself:

```powershell
python scripts/read-recording.py FlyHighScaling_game_2026-12-17_14-32-05.zip
```

It prints a summary: the computer, fps and delay, and every hitch with its likely cause.

## Where the app keeps its files

In `%LOCALAPPDATA%\FlyHighScaling`:

| Path | Contents |
|---|---|
| `settings.json` | Settings |
| `logs\flyhighscaling.jsonl` | Log, rotated at 1 MiB to `previous.jsonl` |
| `gpu-costs.json` | This GPU's measured generation cost |
| `recordings` | The last 10 diagnostics recordings |
| `tune` | FlyHigh's auto-tuning results |
