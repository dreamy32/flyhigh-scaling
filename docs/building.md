# Build from source

[FlyHigh Scaling](../README.md) / [Settings](settings.md) / [Diagnostics](diagnostics.md) / [How it works](how-it-works.md)

You need Rust 1.95 or newer and the MSVC build tools. In PowerShell, from the repository:

```powershell
./scripts/setup-flyhigh.ps1     # puts the pinned FlyHigh release into runtime/flyhigh
cargo run --locked
```

| Script | What it does |
|---|---|
| `scripts/setup-flyhigh.ps1` | Downloads the FlyHigh release the app is pinned to. |
| `scripts/dev.ps1` | Rebuilds and restarts the app on every change in `src` or the Cargo files. Stop with Ctrl+C or `-Stop`. |
| `scripts/package.ps1` | Builds the release archive `dist\FlyHighScaling.zip` with the engine and the Visual C++ runtime. |
| `scripts/read-recording.py` | Prints a summary of a diagnostics recording ([Diagnostics](diagnostics.md#record-a-session)). |

`FLYHIGHSCALING_ENGINE=<folder>` runs another FlyHigh build. Debug builds
only — release builds ignore it, so the shipped exe cannot be pointed at
an arbitrary `flyhigh.dll`.

## Tests

Each module's tests sit next to it in `<module>/tests.rs`; shared helpers are in `src/test_support.rs`.

- `cargo test` runs the fast tests.
- Tests marked `ignore` need a FlyHigh release and a GPU (`./scripts/setup-flyhigh.ps1` or
  `FLYHIGHSCALING_SMOKE_ENGINE=<folder>`). They share one engine, so run them one at a time:
  `cargo test -- --ignored --test-threads=1 <name>`.
