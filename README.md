# CoNET

Use an Android tablet as a second monitor for Windows, over the cable or Wi-Fi.

<p align="center">
  <img src="docs/windows.png" width="49%" alt="CoNET on Windows: overview with live frame rate, delay and bandwidth">
  <img src="docs/windows-dark.png" width="49%" alt="CoNET on Windows in dark mode: display position, refresh rate and picture quality">
</p>
<p align="center">
  <img src="docs/tablet-waiting.png" width="49%" alt="CoNET on the tablet, looking for the PC">
  <img src="docs/tablet-panel.png" width="49%" alt="CoNET session panel on the tablet: pen, touch and key bar settings">
</p>

## Features

- **Fast:** about 141 fps at 2880 × 1800 (144 Hz) and about 6.4 ms from capture to the wire over the
  cable, measured on a hybrid Intel + NVIDIA laptop with a Xiaomi Pad 6.
- **Hardware encoding on hybrid laptops**, frame overlap at 120 and 144 Hz, three capture buffers.
- **Secure:** every session is paired by PIN and encrypted. No PIN is accepted until pairing is opened,
  for two minutes. Pairing secrets are kept with DPAPI on Windows and the Android Keystore on the tablet.
- The picture is never shown, or controllable, over the tablet's lock screen.
- **Cable or Wi-Fi:** finds the PC by itself over USB tethering or the local network.
- **Pen and touch:** pressure curves, pen button as right click or eraser, scroll mode, key bar.
- Light and dark design. Dragging the tablet on the map moves the monitor.
- Settings are kept. Timers relax while the picture is still. 60 Hz unless another rate is chosen, and a
  tablet never reconnects by itself after the PC went down during a session.

## Set up once

1. **PC:** run `CoNET-Setup-1.0.1.exe`.
2. **Tablet:** copy `CoNET-1.0.0.apk` to it and open it.
3. **Pair:** press **Pair tablet** on the PC, then **Pair** on the tablet, and type the PIN.
4. **Optional:** follow **Setup** on the tablet, so the cable and CoNET come on by themselves.

After that, plug in the cable or join the same Wi-Fi.

## Build

Rust 1.100 (MSVC), Android NDK r27c, JDK 17, Gradle 8.9, Inno Setup 6.

```powershell
cargo test --workspace --lib --bin conet-host
cargo build --release -p conet-host --bin conet-host
```

Build `client/native` for `aarch64-linux-android`, copy the `.so` to
`client/app/src/main/jniLibs/arm64-v8a`, then run `gradle assembleRelease` in `client`. Keep the build
folders' paths short: OpenH264 runs into Windows' 260 character limit.

## License

Free software under the GNU General Public License v3.0 or later (see `LICENSE`). Based on
[XDisplay](https://github.com/24f2006988/xdisplay-app) 1.1.0, Copyright (C) 2026 Hrisit Roy, modified in
December 2026.
