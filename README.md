<div align="center">

<img src="docs/media/banner-light.svg#gh-light-mode-only" alt="FlyHigh Scaling">
<img src="docs/media/banner-dark.svg#gh-dark-mode-only" alt="FlyHigh Scaling">

**Smoother games and videos on Windows.<br>New frames between the real ones: a game at 60 fps plays at 120 or 240.**

[![Status: experimental](https://img.shields.io/badge/status-experimental-1c1c1f?style=flat-square&labelColor=57606a)](#download)
[![Windows 10 2004+ | 11](https://img.shields.io/badge/Windows-10%202004%2B%20%7C%2011-1c1c1f?style=flat-square&labelColor=57606a)](#download)
[![Built on FlyHigh Engine](https://img.shields.io/badge/built%20on-FlyHigh%20Engine-1c1c1f?style=flat-square&labelColor=57606a&logo=data%3Aimage%2Fsvg%2Bxml%3Bbase64%2CPHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAxMDAgMTAwIj48ZyB0cmFuc2Zvcm09InRyYW5zbGF0ZSgtMi40MiAtNC41Nikgc2NhbGUoMS4wNjk4KSIgZmlsbD0iI0ZGRkZGRiI%2BPHBhdGggZD0iTTkxLjM2IDcuNTFMNi4wMCA4NC4wMEw0OC4wMSA2MS40OFoiLz48cGF0aCBmaWxsLW9wYWNpdHk9Ii40NSIgZD0iTTkyLjY0IDguNDlMNTEuOTkgNjQuNTJMNzAuMDAgOTQuMDBaIi8%2BPC9nPjwvc3ZnPg%3D%3D)](https://github.com/getflyhigh/flyhigh-engine)
[![Ko-fi](https://img.shields.io/badge/support-ko--fi-1c1c1f?style=flat-square&labelColor=57606a)](https://ko-fi.com/monzikxd)

[**Download**](#download) / [How to use](#how-to-use) / [Settings](docs/settings.md) /
[Diagnostics](docs/diagnostics.md) / [How it works](docs/how-it-works.md)

<img src="docs/media/divider-light.svg#gh-light-mode-only" alt="">
<img src="docs/media/divider-dark.svg#gh-dark-mode-only" alt="">

</div>

<p align="center"><img src="docs/media/screenshot.png" alt="FlyHighScaling: the Generation settings with the GPU time and video memory meters" width="880"></p>

> **Experimental.** Things can break, and settings can change from one version to the next.

## Download

1. Download `FlyHighScaling.zip` from [Releases](../../releases) and unpack it anywhere.
2. Run `FlyHighScaling.exe`. There is nothing to install.

> [!NOTE]
> Windows may warn about an unknown publisher on the first start. Click **More info**, then **Run anyway**.

## How to use

1. Set the game to **borderless** or **windowed**. Windows cannot capture exclusive fullscreen.
2. In FlyHighScaling, open **Sources** and pick the game under **Applications**, or a monitor under **Monitors**.
3. Press **▷** in the title bar or **Ctrl+Alt+F10**. To stop, press **■** or the same keys.

**Ctrl+Alt+F11** shows the FPS counter. The default settings suit most games; every option is explained in
[Settings](docs/settings.md).

## Support

FlyHighScaling is free. If it is useful to you: [ko-fi.com/monzikxd](https://ko-fi.com/monzikxd).

## Credits

Built on the [FlyHigh Engine](https://github.com/getflyhigh/flyhigh-engine) and its models. Other components and their
licences: [Third-party](docs/how-it-works.md#third-party). Building the app yourself: [Build from source](docs/building.md).

## License

Apache License 2.0, see [`LICENSE`](LICENSE). It covers the code of this repository; the FlyHigh models that ship with a
build have their [own licence](https://github.com/getflyhigh/flyhigh-engine/blob/main/models/WEIGHTS_LICENSE.md), and
the other components theirs ([Third-party](docs/how-it-works.md#third-party)).
