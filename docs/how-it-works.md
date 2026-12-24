# How it works

[FlyHigh Scaling](../README.md) / [Settings](settings.md) / [Diagnostics](diagnostics.md) / **How it works**

```text
Windows Graphics Capture ──► shared D3D11 texture ──► FlyHigh stream (Vulkan) ──► shared D3D11 texture
                                                         ▲            ▲                            │
                                         FhPacer: ticks from vblank   camera warp ◄── Raw Input   ▼
                                                                                  flip-model overlay window
```

- **Capture.** Each frame of a window is copied into a texture FlyHigh reads directly, on the GPU's copy queue, so it
  takes little of the game's time. 36 rows are compared first; when they match, the whole frame is, so a repeat is never
  mistaken. Monitors and a render scale below 100 % are compared by a compute shader instead. Right after a new frame,
  the captures that can only repeat it are skipped.
- **Browsers** (experimental, off by default: **Video only in browsers**). Windows captures the whole window as one
  picture, so a chat or a hover effect looks like a frame of the video. What changes a large area at an even pace,
  slower than the display, is taken as the video (`video_area.rs`): changes elsewhere are not its frames, small ones
  inside it (the player's buttons) come with its next frame, and the output covers that area only. Its exact rectangle
  is the one Windows reports as painted with most of its frames (`video_area/painted.rs`). The output's window stays as
  large as the browser's, and a clip shows the video's part of it (`present/layer.rs`), so nothing is resized when the
  video changes. The output comes back over the picture that is there, and goes on once it has caught up.
- **Generation.** FlyHigh writes new frames straight into textures the overlay copies to the screen, and signals them
  with a shared D3D11 fence: no trip through the CPU. FlyHigh runs on the GPU the capture is on.
- **Scheduling.** FlyHigh's pacer ticks from the monitor's vblank, picks the multiplier and lowers it when generation
  falls behind. A frame that is not ready for its tick is replaced by the source frame.
- **Between ticks.** When the output skips DWM and tearing is allowed, frames go out as soon as they are ready rather
  than only on ticks.
- **Delay.** Game mode adds about one source frame plus the generation time. Video and Anime keep one frame of
  lookahead for an even pace.
  While a game in a window leaves the display refreshes to spare, a frame goes out as soon as it is ready
  instead of waiting for a refresh.
- **Windows above the game.** An overlay of another program over the game can make Windows compose the picture, which
  costs a refresh or two. When one stays there for 15 seconds, the title bar warns about it and
  the counter shows "covered". A click on the warning lists the programs, to close or to ignore.

The frames FlyHigh reads stay on the GPU; only when FlyHigh runs on another GPU than the capture (one picked by hand in
**Settings → Engine**) do they go through the CPU. A frame is queued 1 ms before the vblank it goes out on.

## FlyHigh engine

Every FlyHighScaling build ships with the exact FlyHigh release it was tested with, in the `flyhigh` folder next to
`FlyHighScaling.exe`: the library, the DX12 shader compiler, three models and their licences. A new engine comes with a
new FlyHighScaling release. **Settings → Engine** shows the bundled version with a link to its release and lets you
choose the GPU.

Bundled now: **FlyHigh 0.26.0** (C ABI 1.15) with the models **FlyHighFG2**, **FlyHighFG2s** and **FlyHighFG**.

[FlyHigh releases](https://github.com/getflyhigh/flyhigh-engine/releases) /
[Model weights licence](https://github.com/getflyhigh/flyhigh-engine/blob/v0.26.0/models/WEIGHTS_LICENSE.md)

Building the app yourself: [Build from source](building.md).

## Third-party

- [FlyHigh](https://github.com/getflyhigh/flyhigh-engine): the frame generation engine and its models.
- [gpui](https://github.com/zed-industries/zed) 0.2.2, Apache-2.0, in `vendor/gpui` with small patches marked
  `FLYHIGHSCALING PATCH`.
- [Lexend](https://github.com/googlefonts/lexend), SIL Open Font License 1.1 (`assets/fonts/OFL-Lexend.txt`).
- The full list of components and their licences is in **Settings → About**.
