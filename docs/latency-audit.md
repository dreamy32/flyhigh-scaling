# Latency audit (2026-12-20)

Goal: minimum felt input lag. Interpolation cannot beat one source interval
(the in-betweens need the next real frame), so everything below is delay
*added on top of* that interval plus generation time. Estimates are for a
60 fps game unless stated; they are code-derived, not measured on hardware.

## The big ones, fixed

| Source | Was | Fix |
|---|---|---|
| WGC minimum update interval | `MinimumUpdateIntervalSettings::Default`: on Windows 11 24H2+ DWM delivers captured frames every ~16.6 ms, capping capture near 60 fps at any refresh rate (+0–16.7 ms, coarser input sampling) | Ask for `Custom(1 ms)`, retry with Default where unsupported (`capture/mod.rs`) |
| Spread Auto | 1.0 unless tearing+polling, so the real frame waited most of a source interval (+6–12.5 ms at 60 fps) | Auto = 0.5 for games; slow-source floor 0.75 → 0.5 (`preferences.rs`, `pacing.rs`) |
| Camera warp | Silently switched off by every preset, even when the user had enabled it | Presets preserve it. It stays **off by default**: it is experimental and not reliable enough to enable for everyone, even though it is the biggest felt-latency lever (−15–35 ms of camera lag) when it works |
| Pair fence-wait | Worker blocked on the pair's GPU fence under the global GENERATION lock every source frame: pipeline drained, warp stalled behind it | Signal async, collect pair cost when the fence lands (`session.rs`, `gpu_outputs.rs`) |
| Incoming FIFO depth 2 | Under sustained overload every frame was processed exactly one source interval stale, forever | Latest-wins (depth 1) for games; video keeps the queue |
| Layered overlay window | `WS_EX_LAYERED` disqualifies independent flip / hardware planes on many setups → DWM composition | Removed; click-through via `WS_EX_TRANSPARENT` + `WM_NCHITTEST` |
| Composed present lead | Present 1 ms before vblank misses DWM sampling for that refresh → +1 whole refresh (16.7 ms at 60 Hz) | Composed output presents a quarter period early; direct flip keeps 1 ms |
| Relative vblank sleep | `WaitForVBlank` returning late shifted every present past vblank | Sleep to an absolute deadline; median (not minimum) measured period |
| Pacer options | Engine `delay_floor_ms` default 60 left unpinned, `queue_capacity` ≥ 24, `compute_budget` 0.9 starving the game | Game: floor 0, queue = factor + 2, budget 0.6 |
| Defaults | Auto up to x8, render scale pinned 100 %, GPU priority Auto starting at High for ~1 s, browser games classified Video (+1 frame lookahead) | Up to x4, render scale Auto, Auto priority starts realtime and demotes, fullscreen browser = Game |
| Lowest latency preset | Spread 50 %, content Auto, priority Auto, render 100 % — not lowest | Spread 25 %, content Game, priority Realtime, render Auto. Warp untouched (experimental, opt-in only) |

## Smaller, also fixed

- Capture callback order: frame enters the pipeline before crosshair search,
  zone sampling (now ≤ 60 Hz) and recording notes. The WGC pool holds one
  buffer, so callback time delays the next frame's delivery.
- Busy capture path no longer pays a full-frame dispatch + blocking readback
  to classify a frame it is about to drop; the dead checker shader is gone.
- Capture SRV and overlay RTV are cached instead of recreated per frame.
- `SetMaximumFrameLatency(1)` (DXGI default queues up to 3).
- Frame statistics sampled only when read (HUD/debug/recording) or every
  30 presents; diagnostics/logging moved off the present thread.
- Warp waits at most 0.5 ms for the GENERATION lock (was 4 ms) in the
  present thread; generator thread raised to HIGHEST.
- Cadence hold capped at 3 ms (was 6) and released via condvar timeout
  instead of `thread::sleep`, which can floor at ~15.6 ms.
- Serve re-checks each request's deadline inside the batch; expired
  in-betweens are no longer generated ahead of the newest pair.
- GPU priority applies both mechanisms in both directions and returns to
  Normal when a session ends (engine realtime used to latch forever).
- UI poll 150 ms → 50 ms (hotkeys and focus-follow); expensive periodic
  work keeps its cadence.
- Auto render scale now budgets against up to 120 fps source (was 60).

## Second pass (2026-12-20, after the fixes above)

Review of the fix commit found and fixed: capture retry never tried
`Default+Default`; async pair cost was stamped at collection time, not fence
completion (the pacer was fed most of a source interval); `State.game` unset
until first playback (never in warp-only); preview window hit-testing broken
by the overlay's `HTTRANSPARENT`; composed lead reset on transient statistics
failure; slow-source spread floor overriding an explicit spread; zones not
sampled on the CPU capture path.

A repeat audit also found, not in the first list: warp waits synchronously on
its GPU fence in the present thread under the GENERATION lock; `serve()` waits
each mid's fence before submitting the pair (GPU bubble); nobody requests
timer resolution, so condvar/sleep waits can floor at ~15.6 ms; hot threads are
HIGHEST inside a NORMAL priority class (below a HIGH-class game's threads);
`mouse::since` scans the whole 3 s buffer under locks; cadence allocates and
sorts under the state lock per frame; the shared D3D11 immediate context means
the capture `Map` can stall present's `CopyResource` too.

Decisions from the second pass: polling present without tearing is a
non-fix (the show slot does not move without a tearing flag; gain 0, risk of
Present blocking and judder) — hysteresis for past-composition instead. Warp
extrapolation to photon time must not be done blind: whether `now_ms` may be
in the future and whether the engine already extrapolates is undocumented
(bug report item 6); the safe host part is draining the mouse last before
`fh_stream_warp`.

## Still there (next steps, in order)

1. **Synchronous `Map(READ)` per captured frame** in duplicate detection
   (`gpu_frames.rs`): the capture thread blocks until the whole GPU queue
   ahead of the compare dispatch drains. Fix needs a staging ring +
   `DO_NOT_WAIT` with the repeat decision one frame late, plus an explicit
   input fence to the engine (today the Map implicitly guarantees the copy
   finished). Estimated 0.5–3 ms under load, worse on iGPU.
2. **Adapter agreement**: capture device is the default adapter, the engine
   adapter is user-chosen, nothing compares LUIDs. On hybrid laptops the
   import can fail and every frame silently takes a CPU readback + re-upload
   path (+2–8 ms). Needs LUID plumbing and a visible warning.
3. **Polling without the G-Sync toggle**: present-between-refreshes is gated
   on tearing + past-composition; vsync tick quantization costs on average
   half a refresh (8.3 ms at 60 Hz, 2.1 at 240).
4. **Warp extrapolation**: warp aims at mouse-read time, not photon time;
   aiming ~2–4 ms ahead (lead + half scanout) would cut the rest.
5. Output texture pool grows in the hot path up to 48 full frames
   (707 MB at 1440p); preallocate factor + 2 and cap near 12.
6. Per-frame overhead: FFI cost samples and JSON pacer reports under the
   global state lock; HUD `age + display` is an EMA with no tails. The
   recording cannot prove input lag: no input timestamps, present→screen
   lag is one global last value, no frame ids to join stages.

## Bug report for the FlyHigh engine (not fixed here)

Bundled engine is 0.24.0 / ABI 1.11; the engine repo is at 0.25.0 / ABI 1.15.
Most items below are already addressed there — the scaling bundle needs the
upgrade, and until then these are hard floors on latency:

1. `fh_stream_classify` is synchronous with a readback wait, on the critical
   path before push: a second pipeline drain per frame (async
   `classify_begin/classified` exists in 1.15).
2. No way to get pair/mid GPU cost without a CPU fence wait before 1.15
   (`fh_stream_gpu_times`), so hosts either block or measure wall-clock
   including queue time and overstate cost to the pacer.
3. Pair is a monolithic submit before ABI 1.12 (slices): at 144+ Hz a pair
   longer than a tick delays the presents queued behind it in a batch.
4. The auto quality ladder budget assumes 60 fps x2 before ABI 1.14
   (`source_fps`/`factor`): at 120 fps source or x4+ it picks a stage that
   cannot fit the interval, and the queue — and delay — grows.
5. Pacer semantics a host cannot see: does `low_latency=1` fully bypass
   `delay_floor_ms=60`? What do `spread` and `queue_capacity` mean in
   milliseconds of added delay, and what is the minimum sane capacity for
   game mode? The pacer also has no input for refresh rate or vblank phase,
   so "cap at refresh" is inferred from tick cadence.
6. `fh_stream_warp` `now_ms` semantics: does the engine extrapolate mouse
   motion to photon time internally (it has calibration `lag_ms`), or should
   the host pass a target time? Needed for item 4 above.
7. Adapter selection is `vendor:device`, not LUID (fixed in 1.15); auto
   selection ignores the capture source's adapter, and import errors do not
   distinguish the cross-adapter case.
8. Warm-up is monolithic (~400 ms of stage timing) with no steps/precompile
   before 1.15, and model choice needs a double warm-up on the host.
9. `delay_ms` in the pacer report is the *requested* delay but is presented
   next to measured values; a measured `delay_actual_ms` (due → present)
   would let hosts verify the schedule.
10. `fh_vk_semaphore_destroy` waits for the engine queue, stalling stream
    rebuilds; per-stream thread safety is undocumented, so the host
    serializes all engine GPU work behind one global lock.
