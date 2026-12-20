# How it works

[FlyHigh Scaling](../README.md) / [Settings](settings.md) / [Diagnostics](diagnostics.md) / **How it works**

```text
Windows Graphics Capture ──► shared D3D11 texture ──► FlyHigh stream (Vulkan) ──► shared D3D11 texture
                                                         ▲            ▲                            │
                                         FhPacer: ticks from vblank   camera warp ◄── Raw Input   ▼
                                                                                  flip-model overlay
```

- **Capture.** Each frame is copied into a texture FlyHigh reads directly. Repeated frames are found by comparing the
  whole frame on the GPU. If the capture and engine GPUs differ, frames may have to pass through system memory
  instead; the app warns instead of doing it silently.
- **Generation.** FlyHigh writes new frames straight into the texture the overlay draws, and signals them with a shared
  D3D11 fence. On the normal path there are no extra copies; the system-memory fallback above is the exception.
- **Scheduling.** FlyHigh's pacer ticks from the monitor's vblank, picks the multiplier and lowers it when generation
  falls behind. A frame that is not ready for its tick is replaced by the source frame.
- **Between ticks.** When the output skips DWM and tearing is allowed, frames go out as soon as they are ready rather
  than only on ticks.
- **Delay.** Game mode adds about one source frame plus the generation time. Video and Anime keep one frame of
  lookahead for an even pace. Capture asks Windows for a 1 ms minimum update interval: left alone, Windows 11
  24H2 delivers captured frames only every ~16.6 ms, whatever the game and monitor do.

A frame is queued 1 ms before the vblank it goes out on (plus the warp lead when camera warp is on), or a
quarter of a refresh early when DWM composes the output, so it makes that refresh's composition instead of
the next one. HDR is not carried through: capture and output are 8-bit SDR, so an HDR game is tone-mapped by
Windows before capture and the overlay is SDR.

## FlyHigh engine

Every FlyHighScaling build ships with the exact FlyHigh release it was tested with, in the `flyhigh` folder next to
`FlyHighScaling.exe`: the library, the DX12 shader compiler, three models and their licences. A new engine comes with a
new FlyHighScaling release. **Settings → Engine** shows the bundled version with a link to its release and lets you
choose the GPU.

Bundled now: **FlyHigh 0.24.0** (C ABI 1.11) with the models **FlyHighFG2**, **FlyHighFG2s** and **FlyHighFG**.

[FlyHigh releases](https://github.com/getflyhigh/flyhigh-engine/releases) /
[Model weights licence](https://github.com/getflyhigh/flyhigh-engine/blob/v0.24.0/models/WEIGHTS_LICENSE.md)

Building the app yourself: [Build from source](building.md).

## Third-party

- [FlyHigh](https://github.com/getflyhigh/flyhigh-engine): the frame generation engine and its models.
- [gpui](https://github.com/zed-industries/zed) 0.2.2, Apache-2.0, in `vendor/gpui` with small patches marked
  `FLYHIGHSCALING PATCH`.
- [Lexend](https://github.com/googlefonts/lexend), SIL Open Font License 1.1 (`assets/fonts/OFL-Lexend.txt`).
- The main components and their licences are in **Settings → About**.
