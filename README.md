# CoNET

Use an Android tablet as a second monitor for Windows, over the cable or Wi-Fi.

CoNET is a modified version of [XDisplay](https://github.com/24f2006988/xdisplay-app) 1.1.0,
Copyright (C) 2026 Hrisit Roy, changed in December 2026. Like XDisplay it is free software under the
GNU General Public License v3.0 or later (see `LICENSE`). If you pass CoNET on to others, the
license asks you to pass on its source code too.

## Set up once

1. **PC:** run `CoNET-Setup-1.0.0.exe`.
2. **Tablet:** copy `CoNET-1.0.0.apk` to it and open it.
3. **Pair:** press **Pair tablet** on the PC, then **Pair** on the tablet, and type the PIN.
4. **Optional:** follow **Setup** on the tablet, so the cable and CoNET come on by themselves.

After that, plug in the cable or join the same Wi-Fi.

## What changed from XDisplay

- New design, icon and name, in light and dark. Dragging the tablet on the map moves the monitor.
- Every session is paired by PIN and encrypted. The unencrypted USB modes (Accessory, adb tunnel) are gone.
- No PIN is accepted until the user opens pairing, for two minutes.
- Pairing secrets are encrypted: DPAPI and a private folder on Windows, the Android Keystore on the tablet.
- The picture is no longer shown, or controllable, over the tablet's lock screen.
- Working hardware encoding on hybrid laptops, 120 and 144 Hz frame overlap, three capture buffers.
- Settings are kept. Timers relax while the picture is still.

## Build

Rust 1.100 (MSVC), Android NDK r27c, JDK 17, Gradle 8.9, Inno Setup 6.

```powershell
cargo test --workspace --lib --bin conet-host
cargo build --release -p conet-host --bin conet-host
```

Build `client/native` for `aarch64-linux-android`, copy the `.so` to
`client/app/src/main/jniLibs/arm64-v8a`, then run `gradle assembleRelease` in `client`. Keep the build
folders' paths short: OpenH264 runs into Windows' 260 character limit.
