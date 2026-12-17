# Third-party software in the iOS app

The Angelos app bundles these third-party components besides Apple's frameworks. Versions are the
ones pinned in `AngelosBareKit/Package.swift` and `p2p-worklet/package-lock.json` (the fonts: their
files' own version strings); check them again when any changes.

The `BareKit.xcframework.zip` release asset pinned by `bare-kit-swift` v2.5.1 (`2061ef8b`, SHA-256
`c29733de3f41fedf95e3b70bc2c09e77f1ebec8540aac10708ab1b872b1d3e6f`) does **not** ship license or
`NOTICE` files inside the archive itself. The native components below were audited from the exact
upstream build chain (`holepunchto/bare-kit-swift@v2.5.1` → `holepunchto/bare-kit@v3.4.0` →
`holepunchto/bare@v1.39.0` → `holepunchto/libjs#905a61a` →
`holepunchto/chromium-prebuilds@v159.0.8154.28`, `ios-arm64.tar.xz` SHA-256
`97ff82790cc9b06fe70c91eb73f08cffdcc088dd9a3f10d7ae477771df13c6d3`) and its GN-generated
`v8/share/licenses/v8/` and `c++/share/licenses/c++/` files. All bundled components are permissive
(no GPL/LGPL/AGPL).

| Component | Version | License | How it ships |
| --- | --- | --- | --- |
| [bare-kit-swift](https://github.com/holepunchto/bare-kit-swift), [bare-kit](https://github.com/holepunchto/bare-kit), [bare](https://github.com/holepunchto/bare), `libjs`, `libnapi`, `libutf`, `librlimit`, and built-in Bare modules (`bare-buffer`, `bare-fs`, `bare-hrtime`, `bare-inspect`, `bare-logger`, `bare-module`, `bare-module-lexer`, `bare-path`, `bare-sleep`, `bare-structured-clone`, `bare-system-logger`, `bare-timers`, `bare-type`, `bare-type-stripper`, `bare-url`) | `bare-kit-swift` v2.5.1 (`2061ef8b`), `bare-kit` 3.4.0, `bare` 1.39.0 | Apache-2.0 (Copyright Holepunch Inc, see each repo's `NOTICE`) | `BareKit.xcframework`, linked through `AngelosBareKit` |
| [libuv](https://github.com/libuv/libuv) (inside Bare) | 1.53.0 | MIT | statically inside `BareKit.framework` |
| [V8](https://v8.dev) (inside the Bare Kit V8 build; built via `chromium-prebuilds`) | 15.9.128.16 (`chromium-prebuilds` 159.0.8154.28) | BSD-3-Clause (`LICENSE`, `LICENSE.v8`), Strongtalk assembler BSD-3-Clause (`LICENSE.strongtalk`), FDLIBM Sun permissive (`LICENSE.fdlibm`), Valgrind client API header (BSD), Wasm C/C++ API headers (Apache-2.0) | statically inside `BareKit.framework` |
| LLVM C++ runtime (from `chromium-prebuilds` `c++` package: `libcxx`, `libcxxabi`, `llvm-libc`) | Chromium 159.0.8154.28 | Apache-2.0 WITH LLVM-exception (plus Chromium support code, BSD-3-Clause) | statically inside `BareKit.framework` |
| V8 bundled BSD-3-Clause components (`The Chromium Project`, `inspector protocol`) | Chromium 159.0.8154.28 | BSD-3-Clause | statically inside `BareKit.framework` |
| V8 bundled Apache-2.0 components (`Abseil`, `BoringSSL` [Apache-2.0 / ISC / OpenSSL / SSLeay], `Fiat-Crypto`, `Highway`, `ryu`, `diplomat-runtime`, `either`, `serde`, `serde_core`, `smallvec`, `stable_deref_trait`, `utf16_iter`, `utf8_iter`, `write16`) | Chromium 159.0.8154.28 | Apache-2.0 (BoringSSL also carries ISC / OpenSSL / SSLeay notices) | statically inside `BareKit.framework` |
| V8 bundled LLVM-exception component (`dragonbox` [Apache-2.0 WITH LLVM-exception / BSL-1.0]) | Chromium 159.0.8154.28 | Apache-2.0 WITH LLVM-exception | statically inside `BareKit.framework` |
| V8 bundled MIT components (`fast_float`, `FP16`, `simdutf unicode transcoder`, `strck`) | Chromium 159.0.8154.28 | MIT | statically inside `BareKit.framework` |
| V8 bundled Unicode / ICU components (`icu` [ICU4C + embedded data], `fixed_decimal`, `icu_capi`, `icu_collections`, `icu_decimal`, `icu_locale`, `icu_locale_core`, `icu_locale_fallback`, `icu_normalizer`, `icu_pattern`, `icu_plurals`, `icu_provider`, `icu_provider_adapters`, `litemap`, `potential_utf`, `tinystr`, `unicode-ident` [Apache-2.0 + Unicode-3.0], `writeable`, `yoke`, `zerofrom`, `zerotrie`, `zerovec`) | Chromium 159.0.8154.28 | Unicode-3.0 (`icu` also includes MIT/BSD third-party notices in its `LICENSE`) | statically inside `BareKit.framework` |
| [hyperdht](https://github.com/holepunchto/hyperdht) and its MIT JavaScript dependencies (`bogon`, `dht-rpc`, `fast-fifo`, `generate-object-property`, `generate-string`, `hypercore-crypto`, `nat-sampler`, `protomux`, `queue-tick`, `record-cache`, `safety-catch`, `signal-promise`, `sodium-secretstream`, `sodium-universal`, `streamx`, `teex`, `time-ordered-set`, `timeout-refresh`, `xache`, `z32`) | `hyperdht` 6.37.0 (pinned in `p2p-worklet/package-lock.json`) | MIT | inside `p2p-worklet.bundle` |
| Holepunch / Bare Apache-2.0 JavaScript dependencies (`@hyperswarm/secret-stream`, `adaptive-timeout`, `b4a`, `bare-addon-resolve`, `bare-ansi-escapes`, `bare-assert`, `bare-buffer`, `bare-events`, `bare-fs`, `bare-host-parser`, `bare-module-resolve`, `bare-path`, `bare-semver`, `bare-stream`, `bare-url`, `blind-relay`, `compact-encoding`, `compact-encoding-bitfield`, `compact-encoding-net`, `events-universal`, `hypercore-id-encoding`, `hyperdht-address`, `hyperschema`, `kademlia-routing-table`, `noise-handshake`, `require-addon`, `text-decoder`, `unslab`, `which-runtime`) | pinned in `p2p-worklet/package-lock.json` | Apache-2.0 | inside `p2p-worklet.bundle` |
| ISC JavaScript dependencies (`bits-to-bytes` 1.3.0, `nanoassert` 2.0.0, `noise-curve-ed` 2.1.0) | pinned in `p2p-worklet/package-lock.json` | ISC | inside `p2p-worklet.bundle` |
| [sodium-native](https://github.com/holepunchto/sodium-native) (with libsodium, ISC) | 5.2.2 | MIT | addon framework embedded by `scripts/embed-ios-p2p-worklet.sh` |
| [udx-native](https://github.com/holepunchto/udx-native) | 1.22.2 | Apache-2.0 | addon framework |
| [bare-type](https://github.com/holepunchto/bare-type) | 1.6.0 | Apache-2.0 | addon framework |
| [bare-inspect](https://github.com/holepunchto/bare-inspect) | 3.1.11 | Apache-2.0 | addon framework |
| [Google Sans](https://github.com/googlefonts/googlesans) (Regular, Italic, Medium, Medium Italic, SemiBold, SemiBold Italic, Bold) | 14.000 (the files' version string) | OFL-1.1, © 2025 The Google Sans Project Authors; text in `GoogleSans-OFL.txt` | `.ttf` files in the app bundle, with the license text; the same files as desktop's and Android's (`apps/desktop/assets/fonts`, referenced by the Xcode project) |
| [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) (Regular, Italic, Medium, Bold) | 1.000 (the files' version string) | Apache-2.0, as these files' name table states (later releases are OFL-1.1), © 2000-2020 JetBrains s.r.o.; text in `JetBrainsMono-LICENSE.txt` | as Google Sans |

The Rust core (`HermesCore.framework`) links the crates in the workspace `Cargo.lock`; their
notices are listed with the core, not here. GN's `v8/share/licenses/v8/THIRD_PARTY_LICENSES` also
enumerates build-time-only Rust proc-macro/codegen crates used to compile ICU4X on the build host
(`diplomat`, `diplomat_core`, `displaydoc`, `proc-macro2`, `quote`, `serde_derive`, `syn`,
`synstructure`, `yoke-derive`, `zerofrom-derive`, `zerovec-derive`); they are not linked into
`BareKit.framework` (their upstream licenses are Apache-2.0, MIT, and Unicode-3.0).

## Redistribution checklist (owner to-do before public TestFlight / App Store release)

Because `BareKit.xcframework.zip` does not embed license or `NOTICE` files in the binary bundle,
the app currently ships no in-app acknowledgements screen or `Settings.bundle`. Before wider
TestFlight or App Store distribution, bundle an in-app acknowledgements screen (or `Settings.bundle`)
containing the component table above together with the required binary-redistribution notices:

- **Apache-2.0** license text and upstream `NOTICE` files (`bare-kit-swift`, `bare-kit`, `bare`,
  `libjs`, `chromium-prebuilds`, Holepunch JS/addon packages, and V8's Apache-2.0 dependencies).
- **BSD-3-Clause** copyright notices, conditions, and disclaimers (V8 `LICENSE` / `LICENSE.v8`,
  Strongtalk `LICENSE.strongtalk`, The Chromium Project, and `inspector protocol`).
- **Apache-2.0 WITH LLVM-exception** (`libcxx`, `libcxxabi`, `llvm-libc`, `dragonbox`).
- **MIT** and **ISC** copyright/permission notices (`libuv`, `hyperdht` & MIT JS deps,
  `sodium-native`/libsodium, `fast_float`, `FP16`, `simdutf`, `strck`, and ISC JS deps).
- **Unicode-3.0** license/permission notices (`icu` and the ICU4X crates), plus **FDLIBM**
  (`LICENSE.fdlibm`) and **BoringSSL** notices (sourced verbatim from
  `holepunchto/chromium-prebuilds@v159.0.8154.28` `ios-arm64.tar.xz`:
  `v8/share/licenses/v8/{LICENSE,LICENSE.v8,LICENSE.strongtalk,LICENSE.fdlibm,THIRD_PARTY_LICENSES}`
  and `c++/share/licenses/c++/THIRD_PARTY_LICENSES`).
