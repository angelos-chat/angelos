# Third-party software in the Android app

The Angelos Android app bundles these third-party components besides the Android platform SDK.
Versions are pinned in `apps/android/gradle/libs.versions.toml` and `p2p-worklet/package-lock.json`;
update this file whenever either changes.

| Component | Version | License | How it ships |
| --- | --- | --- | --- |
| [Google Sans](https://github.com/googlefonts/googlesans) (Regular, Italic, Medium, Medium Italic, SemiBold, SemiBold Italic, Bold) | 14.000 (the files' version string) | OFL-1.1, © 2025 The Google Sans Project Authors; text in `apps/desktop/assets/fonts/GoogleSans-OFL.txt` | `.ttf` files in `designsystem/src/main/res/font/`; the same files as desktop's |
| [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) (Regular, Italic, Medium, Bold) | 1.000 (the files' version string) | Apache-2.0, as these files' name table states, © 2000-2020 JetBrains s.r.o.; text in `apps/desktop/assets/fonts/JetBrainsMono-LICENSE.txt` | as Google Sans |
| [ZXing Core](https://github.com/zxing/zxing) (`com.google.zxing:core`) | 3.5.4 | Apache-2.0 (see its `NOTICE`) | Pure-Java QR decoder (no Google Play Services) |
| [AndroidX CameraX](https://developer.android.com/jetpack/androidx/releases/camera) (`camera-core`, `camera-camera2`, `camera-lifecycle`, `camera-compose`) | 1.7.0 | Apache-2.0 | In-app QR scanner viewfinder and `ImageAnalysis` (16 KB ELF-aligned JNI helpers) |
| [AndroidX & Jetpack Compose](https://developer.android.com/jetpack/androidx) (`compose-bom` 2026.09.00, `activity-compose` 1.13.0, `core-ktx` 1.19.1, `lifecycle` 2.11.0, `navigation3` 1.2.1, `browser` 1.10.0) | pinned in `gradle/libs.versions.toml` | Apache-2.0 | UI, lifecycle, navigation, and Custom Tabs |
| [kotlinx.coroutines](https://github.com/Kotlin/kotlinx.coroutines) (`kotlinx-coroutines-core`, `kotlinx-coroutines-android`) | 1.11.0 | Apache-2.0 | Coroutine runtime |
| [JNA](https://github.com/java-native-access/jna) (`net.java.dev.jna:jna`) | 5.19.1 | Apache-2.0 / LGPL-2.1 (used under Apache-2.0) | UniFFI native bridge (`libjnidispatch.so`) |
| [rustls-platform-verifier](https://github.com/rustls/rustls-platform-verifier) (`rustls:rustls-platform-verifier`) | 0.1.1 (from `Cargo.lock`) | Apache-2.0 / MIT | Android TLS certificate verification JNI helper |
| [bare-kit-kotlin](https://github.com/holepunchto/bare-kit-kotlin) (`bare-kit-kotlin-quickjs`) | v0.2.9 (SHA-256 pinned in `gradle/verification-metadata.xml`) | Apache-2.0 (Copyright Holepunch Inc, see its `NOTICE`) | Bare Kit QuickJS AAR (`libbare-kit.so`) |
| [hyperdht](https://github.com/holepunchto/hyperdht) and its MIT JavaScript dependencies (`bogon`, `dht-rpc`, `fast-fifo`, `generate-object-property`, `generate-string`, `hypercore-crypto`, `nat-sampler`, `protomux`, `queue-tick`, `record-cache`, `safety-catch`, `signal-promise`, `sodium-secretstream`, `sodium-universal`, `streamx`, `teex`, `time-ordered-set`, `timeout-refresh`, `xache`, `z32`) | `hyperdht` 6.37.0 (pinned in `p2p-worklet/package-lock.json`) | MIT | inside `assets/p2p-worklet.bundle` |
| Holepunch / Bare Apache-2.0 JavaScript dependencies (`@hyperswarm/secret-stream`, `adaptive-timeout`, `b4a`, `bare-addon-resolve`, `bare-ansi-escapes`, `bare-assert`, `bare-buffer`, `bare-events`, `bare-fs`, `bare-host-parser`, `bare-module-resolve`, `bare-path`, `bare-semver`, `bare-stream`, `bare-url`, `blind-relay`, `compact-encoding`, `compact-encoding-bitfield`, `compact-encoding-net`, `events-universal`, `hypercore-id-encoding`, `hyperdht-address`, `hyperschema`, `kademlia-routing-table`, `noise-handshake`, `require-addon`, `text-decoder`, `unslab`, `which-runtime`) | pinned in `p2p-worklet/package-lock.json` | Apache-2.0 | inside `assets/p2p-worklet.bundle` |
| ISC JavaScript dependencies (`bits-to-bytes` 1.3.0, `nanoassert` 2.0.0, `noise-curve-ed` 2.1.0) | pinned in `p2p-worklet/package-lock.json` | ISC | inside `assets/p2p-worklet.bundle` |
| [sodium-native](https://github.com/holepunchto/sodium-native) (with libsodium, ISC) | 5.2.2 | MIT | Android native addon (`jniLibs/*/libsodium-native*.so`) |
| [udx-native](https://github.com/holepunchto/udx-native) | 1.22.2 | Apache-2.0 | Android native addon (`jniLibs/*/libudx-native*.so`) |
| [bare-type](https://github.com/holepunchto/bare-type) | 1.6.0 | Apache-2.0 | Android native addon (`jniLibs/*/libbare-type*.so`) |
| [bare-inspect](https://github.com/holepunchto/bare-inspect) | 3.1.11 | Apache-2.0 | Android native addon (`jniLibs/*/libbare-inspect*.so`) |

The Rust core (`libhermes_core.so`) links the crates in the workspace `Cargo.lock`; their notices
are tracked with the workspace core.

Apache-2.0 asks that redistributions carry the license and any `NOTICE` text: include an in-app
open-source notices view (or bundled notices asset) carrying the components above before public
Play Store or direct-APK distribution.
