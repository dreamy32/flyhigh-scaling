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
| Pacer options | Engine `delay_floor_ms` default 60 left unpinned, `queue_capacity` ≥ 24, `compute_budget` 0.9 starving the game | Game: floor 0, queue = max(ceiling + 2, 6) for games, budget 0.6 |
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
- Cadence hold released via condvar timeout instead of `thread::sleep`,
  which can floor at ~15.6 ms. (Capping the hold at 3 ms was tried and
  reverted: even pacing is opt-in and needs a full refresh quantum, as
  its tests show.)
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

The second-pass items were then fixed too: timer resolution requested for
the session, MMCSS Games on the hot threads, `mouse::since` binary search,
cadence without per-frame allocation, cached vblank median and warp-lead
p95, zone sampler SRV/buffer reuse, crosshair search on a side thread,
serve split into submit/answer so the pair submit no longer waits behind
mid fences (GPU bubble), warp fence wait moved outside GENERATION+side,
uncapped warp capped at refresh×2, game input pool filled at supply.
A second review of all of it found and fixed another round: unbounded
pair-cost queue under GPU hang, `outputs_failed` latching forever, pacer
report cache race, pool cap/keep/queue not closing at x32, warp result
surviving a stream rebuild, serve errors stranding pacer requests,
async dedup delivering under its lock and abandoning textures the GPU
may still write, bundle redaction gaps.

## Still there (next steps, in order)

1. **Synchronous `Map(READ)` per captured frame** in duplicate detection
   (`gpu_frames.rs`): the capture thread blocks until the whole GPU queue
   ahead of the compare dispatch drains. Implemented behind
   `FLYHIGHSCALING_ASYNC_DEDUP=1`: 3-slot staging ring, decision against
   the last submitted frame with an accumulated aside mask (error only
   toward an extra New), resolver thread polling `DO_NOT_WAIT` so the
   last frame of a static scene still delivers, frames reach the engine
   only after their flag Map succeeds so no engine fence is needed.
   Needs A/B measurement on Windows before it can default on:
   same game/scene, 3 runs each way, record diagnostics on.
   Compare capture callback time (log `async_dedup` stats line:
   submitted/resolved/stalls and New/Repeat/Aside mix), HUD age
   p95/p99, source rate, and visually torn or repeated frames;
   repeat on an iGPU and at 30 fps video (static scenes are where
   the resolver path matters). Default it on only if callback
   time drops with no rise in stalls, Aside share or age tails.
   Speculative delivery before the decision would need `fh_vk_wait`
   (bug report).
2. **Adapter agreement**: capture LUID is read and compared against an
   explicit Engine GPU selector, mismatch and CPU-fallback latches now
   warn visibly instead of silently round-tripping. Still open: creating
   the capture device on the engine adapter (windows-capture takes no
   device; needs a crate patch) and the Automatic policy, plus LUID
   selection in the engine (ABI 1.15).
3. **Polling without the G-Sync toggle**: decided non-fix (above). The
   remaining lever is hinting the VRR toggle when past-composition is
   stable and tearing is supported but off, and an adaptive composed
   lead measured against the real DWM deadline.
4. **Warp extrapolation**: warp aims at mouse-read time, not photon time.
   The residual is ~10–14 ms at 60 Hz, ~5–6 at 144, ~4 at 240 (lead +
   half scanout), so a capped ~3–4 ms horizon is the safe shape — but
   only once the engine documents `now_ms` semantics (bug report 6).
5. Output pool: capped by queue+8, preallocated, keep queue+4,
   exhaustion skips the mid in game mode. Remaining: preallocate on live
   factor raise, video prealloc below its working set.
6. Instrumentation: pacer report cached 150 ms, display lag deduped by
   PresentCount, age/display p95/p99 rings in the HUD, frame sequence in
   recording rows. Still missing to *prove* input lag: input timestamps
   in the recording (privacy decision), generated-frame provenance
   (prev/current sequence), per-present display rows joined by id.

## Third pass (2026-12-20, fresh eyes + quality)

Six parallel lines (hot-path allocations/timers, locks/recovery,
extreme modes, two independent diff reviews, property tests) plus
a quality pass over the whole diff. Property/fuzz standalone
harnesses: 6,023,022 checks, 0 failures (cadence, pacing/spread,
dedup Decider, preferences/presets, zones/crosshair).

Found and fixed: dead sessions latching forever (reconcile never
restarted them; now backoff restart), RTV cache breaking
ResizeBuffers, refresh-rate change without bounds change keeping
the old period, mouse-history replay into fresh streams, Display/
FPS rates capped by an unrelated max_factor, auto render scale
budgeting one mid instead of the batch and flooring at 50%,
output pool retry only on rebuild, warp fence wait up to 1 s with
a permanent latch, GPU priority last-writer-wins across sessions,
pair cost double-counting the mids ahead of it, uncapped present
quantized to its 1 ms grid, NONE presentation mode read as direct
flip, cadence releases going backwards, presets switching
warp-only off through the rate, video inheriting the 60 ms delay
floor and 0.9 compute budget unpinned.

Quality: the diff is not garbage, but it was inflated. Removed
without behaviour change: the dead slow-spread floor and its
plumbing, speculative `parse_luid`, a one-variant `Entry` enum,
manual `Ring` derives, duplicated abandon paths. What remains
large is deliberate: async dedup behind its flag (~700 lines —
delete it if it does not default on after the A/B above; keeping
speculative code is the failure mode), the diagnostic bundle
(issue #2) with path redaction, and instrumentation (p95/p99
tails, frame ids) that exists to prove the latency numbers on
hardware and can shrink after validation. Comments are denser
than the base codebase (6 comment lines in 26k); they mostly
explain why, and the concurrency invariants need them.

## Fourth pass (2026-12-20, uncovered ground)

Six lines: UI dead ends, bundle privacy, start/focus/sleep,
multi-monitor/HDR/VRR, x32/360 Hz limits and idle power, docs
against code. Fixed: warp-only field of view unreachable, even
pacing offered for Anime where it does nothing, Uncapped defeated
by Cap at refresh rate, per-app Auto render scale never following
live, compact pills overflowing the minimum width; bundle
redaction covering only the exact USERPROFILE (8.3 names, renamed
or other accounts, UNC hosts, mixed separators and an empty
USERPROFILE all leaked; monitor PnP ids rode along; the log was
both rotated files whole); sessions whose capture closed without
an error staying dead forever, restart backoff never clearing,
preload failure enabling anyway, stale frames surviving rebuild,
mouse backlog after a pause feeding calibration; refresh changes
not reapplying pacer options/pool, stale vblank median after a
refresh change, vblank never re-resolving, monitor overlay losing
topmost, pacer request buffer overflowing at x32 video, HDR
displays silently going SDR (now logged and warned; carrying HDR
needs a wider engine input); idle wakeups in the gpui vsync
thread, PDH sampling with no reader, and an unchanged HUD forcing
full-frame presents. Redaction is fuzzed: 200,000 random path
spellings, the account never survives.

Deliberately not done: parking a session through minimize/
occlusion instead of teardown (the right fix for alt-tab, but a
session-state change to make with hardware to test on; plan
below), a VRR cap at Hz-3 (needs `display_headroom` semantics
from the engine), skipping warp redraws of a static frame
(unknown engine settle behaviour), slowing the 50 ms UI poll in
the tray (it is the hotkey latency).

## Fifth pass (2026-12-20, final)

Five lines: rational refresh, FFI error handling, handle leaks
and toggle races, UI accessibility, fuzz of uncovered logic
(84.2M checks: restart backoff, preset/live classification,
mouse history — preset logic held, including warp never being
enabled by a preset).

Fixed: exact refresh period from `QueryDisplayConfig` rationals
(59.94/119.88/239.76; the integer `dmDisplayFrequency` floors to
59/119/239 and the tearing grid then misses a refresh every
~1.1 s); `fh_last_error` null check (was UB on the error path);
`fh_stream_next_input` negative codes other than -1 are errors,
not huge slots; JSON report buffer capped at 16 MiB (was
512 MiB of allocation on a persistent error, repeated every
150 ms); `fh_pacer_options_init` checked like every other
options init; DLL/symbol load errors carry the DLL and symbol
name; pacer options are only committed locally after the engine
accepts them; NaN pacer deadlines read as absent. Session
teardown is now tracked: a dying session blocks a restart on
the same target until its supervisor finishes (fast toggle used
to overlap two captures, two overlays and two engine streams),
and the timer-resolution guard lives in the supervisor. Manual
actions clear the restart backoff (a hand fix no longer waits
out 8 s), the age reset requires frames, permanent failures
back off to a minute, outputs backoff escalates on
preallocate/queue failures too (was pinned at 2 s forever under
VRAM pressure), the first mouse batch after start is no longer
dropped when the hub was empty, GPU priority applies under the
arbitration lock and releases via a Drop guard. Keyboard
navigation exists (Tab/Shift+Tab/Esc, visible focus ring,
disabled controls skipped), hotkey recording cancels on window
deactivation instead of killing global hotkeys until return,
the `?` hint target is 25 px, the global GPU limit has a
control in Advanced (it was JSON-only and presets stomped it),
tray opens from the keyboard where the shell sends the
notification.

Not done, with reasons: screen-reader semantics (vendored GPUI
has no AccessKit/UIA — a project, not a patch); localization
(~400 strings, no target language, layout and Lexend are not
ready — a catalogue now would rot); a dead engine Runtime is
still cached forever, so device-lost loops restarts until the
app restarts (invalidating it safely needs care around live
streams — do it with hardware); cost-sample/tick FFI errors
still kill the session instead of degrading (needs the error
taxonomy from bug report item 5 to do honestly); warp/import
latches have no timed retry yet.

### Parking plan (minimize/occlusion)

Today minimize drops the target from `wanted`
(`application_targets` skips iconic windows, `bounds()` returns
None), reconcile tears the session down, and restore pays a
full rebuild plus engine warm-up. Parking instead: keep the
session in the map with a `parked` flag when the target is
iconic/occluded but the process lives; stop capture and hide
the overlay, keep stream/pacer/pool; on restore, resume
capture, drop stale `latest`/incoming, re-resolve bounds and
refresh, recalibrate warp mouse state. Open questions only
hardware answers: does WGC deliver frames for an iconic window
or go silent (and does the session survive its `on_closed`),
does the overlay need explicit hide or does bounds=None
already park it, how stale the first frames after restore are,
and whether exclusive-fullscreen alt-tab (device loss) takes
the same path or the restart path. Implement behind the
existing reconcile with the dying-session tracking above, test
alt-tab/minimize/occlusion on a real desktop before defaulting.

## Latency budget after the fixes (code estimates, 60 fps game)

Unavoidable: one source interval (16.7 ms) + generation + half a refresh
of present quantization. Removed on top of that, where present: capture
cap ~0–16.7 ms, spread hold ~6–12.5, composed extra refresh 16.7,
incoming FIFO 16.7 under overload, pair fence drain, pacer floor/queue
inflation, callback side work, timer granularity up to ~15.6 on waits.
What remains measurable on hardware: `delay_ms` in the pacer sample,
HUD age/display tails, `screen: composed · plane · direct` counts,
source rate above 60 fps, pool cap-hits, report FFI timing.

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
6. `fh_stream_warp` `now_ms` semantics: is it wall-clock now or the target
   time the camera should reach? May it be in the future, is it clamped to
   the last mouse sample, does the engine extrapolate velocity past the
   last sample (window, decay, stale timeout, angular cap), and does it
   add its own prediction horizon (double extrapolation if the host also
   aims ahead)? What exactly is calibration `lag_ms` in the turn formula —
   `mouse(now) - mouse(pts - lag)` or `mouse(now - lag) - mouse(pts - lag)`
   — and what are the scale/thresholds of `r`? `WarpOptions` has no
   horizon/gain/decay fields for the host to bound prediction. A test
   vector (constant velocity → stop → reverse, expected angle vs `now_ms`
   past the last sample) would settle it.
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
11. No input fence: `fh_stream_classify`/`push` cannot wait on a host
    D3D11 fence (`fh_vk_wait`), so speculative delivery of a captured frame
    before its duplicate check resolves is impossible; the host must hold
    the frame until a CPU Map proves the producer dispatch finished. Also
    undocumented whether classify/push/generate share one queue, which
    decides if a standalone wait call would even order correctly.
12. Pacer report is JSON behind a lock with no thread-safe snapshot API;
    calibration report likewise. Cheap structured getters would let hosts
    stop serializing instrumentation against generation.
