# Third-party software

CoNET is a modified version of XDisplay 1.1.0, Copyright (C) 2026 Hrisit Roy
(https://github.com/24f2006988/xdisplay-app). It is licensed under the GNU General Public License v3.0 or later (see `LICENSE`).
It includes or redistributes the following third-party components, each under its own license.
The full license texts are in `licenses/THIRD_PARTY_LICENSES.txt`.

## Redistributed with the Windows installer

| Component | Use | License | Source |
|---|---|---|---|
| Virtual Display Driver (MttVDD) 25.7.23, signed driver package | Gives Windows the extra monitor that is streamed to the device | MIT (`installer/redist/vdd/LICENSE.txt`) | https://github.com/VirtualDrivers/Virtual-Display-Driver |

## Compiled in

The Windows host and the Android native library are built from Rust crates published on
crates.io. All of them are under permissive licenses compatible with the GPL-3.0 (MIT,
Apache-2.0, BSD-2-Clause, BSD-3-Clause, Zlib, Unlicense, Unicode-3.0). Notable ones:

| Crate | Use | License |
|---|---|---|
| `windows`, `windows-capture` | Win32 / Windows Graphics Capture bindings | MIT OR Apache-2.0 / MIT |
| `tokio` | Async networking on the host | MIT |
| `openh264` (bundles Cisco OpenH264 source) | Software H.264 fallback encoder | BSD-2-Clause |
| `spake2`, `chacha20poly1305`, `sha2`, `hkdf` | Pairing and encryption | MIT OR Apache-2.0 |
| `jni`, `ndk`, `android_logger` | Android integration | MIT OR Apache-2.0 |

Run `cargo tree -e normal --format "{p} {l}"` in the repository root or in `client/native` for
the complete list.

`host/vendor/windows-capture` is windows-capture 2.0.1 (MIT, see its `LICENCE`) with three capture
buffers instead of one.

The Android app uses AndroidX Core (`androidx.core:core-ktx`, Apache-2.0).

Note on H.264/HEVC: the hardware encoders and decoders used are provided by the GPU and phone
vendors through Windows Media Foundation and Android MediaCodec. The OpenH264 fallback is
compiled from source; Cisco's patent license covers only Cisco's own prebuilt binaries.
