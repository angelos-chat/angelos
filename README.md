<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/branding/angelos-lockup-dark.svg">
    <img src="assets/branding/angelos-lockup-light.svg" alt="Angelos" width="320">
  </picture>
</p>

# Angelos

Angelos puts your [Hermes Agent](https://github.com/NousResearch/hermes-agent) agents on your Mac,
Android phone, iPhone and iPad, and reaches them **peer to peer**: scan a QR code once, and your
phone connects to the gateway at home or on your server, encrypted end to end. No VPN, no
open ports, no account, and no service of ours in the middle.

<p align="center">
  <img src="assets/screenshots/chats.png" alt="The chat list, with a row of bots above it" width="200">
  <img src="assets/screenshots/approval.png" alt="An agent asking for approval to run a command" width="200">
  <img src="assets/screenshots/bots.png" alt="The bots and group chats" width="200">
  <img src="assets/screenshots/pair.png" alt="Pairing with a gateway from a QR code" width="200">
</p>

Angelos connects to a Hermes gateway **you already run**. It includes no AI model and no hosted
service, and it never starts or manages a Hermes backend.

Angelos is an independent project. It is not made or endorsed by the authors of Hermes Agent.

**Status: beta.** Expect rough edges, and please report what breaks.

## Get the app

- **macOS:** download the latest build from
  [Releases](https://github.com/angelos-chat/angelos/releases).
- **Android and iPhone / iPad:** the beta is on its way to Google Play and TestFlight. Until then,
  build from source as described below.

## Peer to peer: your agents, reachable from anywhere

An agent that runs on your own machine is usually stuck behind your router. Reaching it from a
phone normally means a VPN, a tunnel service, port forwarding or a hosted relay that sees your
traffic. Angelos needs none of them.

- **Pair once with a QR code.** The gateway prints a single-use invite; you scan it or paste the
  link, check the server's fingerprint and confirm.
- **Encrypted end to end.** The app and the gateway find each other over the public
  [HyperDHT](https://github.com/holepunchto/hyperdht) network, made by
  [Holepunch](https://holepunch.to), and talk through an encrypted Noise channel. Only your device
  and your gateway hold the keys.
- **Nothing to set up on the network.** It is built to work from mobile data, behind a home router and
  across networks, with no ports opened and no VPN installed.
- **No account and no service of ours.** There is nothing to sign up for and no server of ours
  between you and your agents.
- **You stay in control.** Each device is paired by name and can be unpaired from the gateway at any
  time.

The gateway side is [**hermes-p2p**](https://github.com/angelos-chat/hermes-p2p), a small companion
that runs next to a stock Hermes install, in Docker or on a Linux server.

1. Install hermes-p2p on the machine that runs your gateway, following its
   [quickstart](https://github.com/angelos-chat/hermes-p2p#quickstart).
2. Create an invite there: `hermes-p2p invite --label "My Phone"`. It prints a code and a QR code.
3. In Angelos, choose **Add Gateway**, then **P2P**, and scan the QR code or paste the invite.

Manage paired devices with `hermes-p2p unpair` and the other commands in the
[hermes-p2p README](https://github.com/angelos-chat/hermes-p2p#readme). The invite format both
sides use is specified in [`protocol/p2p-invite-v1.md`](protocol/p2p-invite-v1.md).

## What you can do

- **Chat with your agents.** Streaming replies, markdown, code, tool activity and files.
- **Approve from anywhere.** When an agent needs permission or asks a question, you get a
  notification and answer it in the chat.
- **Work with bots.** Each Hermes profile is a bot with its own face and its own chat.
- **Pick the model per chat.** Model, reasoning effort and approval mode, from the composer.
- **Share into a chat.** Send photos, files, links and text from other apps (phones).
- **Follow the work.** Projects, group chats and a Kanban board for the tasks your agents run.
- **Keep reading offline.** Chats you have opened are kept on the device.

## What you need

- A running Hermes Agent gateway, with hermes-p2p beside it for peer-to-peer connections.
- **Android 15** or later, or **iOS / iPadOS 18** or later, or a Mac.

## Other ways to connect

Peer to peer is the way Angelos is meant to be used, but it is not the only one:

| Kind | How it works |
| --- | --- |
| Direct | Enter the gateway's address and sign in with a token or a password. For a gateway you can already reach, for example on your own network. |
| SSH | Angelos opens the tunnel itself; no other app is needed. |

You can add several gateways, of any kind, and use them side by side.

## Privacy

Angelos has no account and no server of its own. Your chats travel between the app and the gateway
you connect it to. The apps include no analytics or crash-reporting library. Tokens, passwords and
keys are stored in the Android Keystore or the Apple Keychain.

## Building from source

The three apps share one Rust core (`core/`), exported to Kotlin and Swift with UniFFI.

| Path | What it is |
| --- | --- |
| `core/` | The shared Rust core: gateways, sessions, reconnect, SSH, TLS, P2P pairing, design tokens. |
| `apps/android/` | The Android app (Kotlin, Jetpack Compose). |
| `apps/ios/` | The iPhone and iPad app (SwiftUI). |
| `apps/desktop/` | The macOS app (Rust and GPUI). |
| `p2p-worklet/` | The HyperDHT JavaScript worklet used for peer-to-peer connections. |
| `protocol/` | The gateway contract (OpenRPC) and the P2P invite specification. |
| `tools/fake-gateway/` | A fake gateway for tests and manual runs. |
| `scripts/` | Binding generators and the worklet and iOS framework builds. |

Everything needs a Rust toolchain (`rustup`) and Node.js 26 or later.

**Core and worklet tests** (any host):

```sh
cargo test
(cd p2p-worklet && npm ci --ignore-scripts && npm test)
```

**Android.** JDK 21, the Android SDK (platform 37.2, build-tools 37.0.0), NDK 30.0.16248370, the Rust
targets `aarch64-linux-android` and `x86_64-linux-android`, and `cargo-ndk` 4. On Linux, also the
OpenSSL development headers.

```sh
export JAVA_HOME=<jdk-21> ANDROID_HOME=<sdk>
cd apps/android
./gradlew :app:assembleDebug     # debug APK in app/build/outputs/apk/debug/
./gradlew test                   # unit tests
```

`./gradlew :app:assembleRelease` gives an unsigned release APK; sign it with your own key.

**iPhone and iPad.** A Mac with Xcode 16.3 or later.

```sh
scripts/build-ios-xcframework.sh     # builds the core and the P2P worklet for iOS
open apps/ios/Angelos.xcodeproj      # then run or test the Angelos scheme
```

Run the script again after changing `core/` or `p2p-worklet/`. The project carries the maintainers'
Apple team; choose your own under Signing & Capabilities to run on a device.

**macOS.**

```sh
apps/desktop/run-macos.sh                                 # build and run a development build
(cd apps/desktop && SIGN_IDENTITY=- ./package-angelos.sh) # package a locally signed Angelos.app
```

After changing the core's exported interface, regenerate the bindings with
`scripts/generate-kotlin-bindings.sh` and `scripts/generate-swift-bindings.sh`.

## Reporting problems

Open an issue and say which app and version, how the gateway is connected (Direct, SSH or P2P), what
you did and what happened. Remove tokens, passwords and invite links from logs and screenshots first.

**Security problems:** please do not open a public issue. Use **Report a vulnerability** under this
repository's **Security** tab.

## Built on

Angelos's peer-to-peer connection stands on other people's work:

- [**HyperDHT**](https://github.com/holepunchto/hyperdht) by [Holepunch](https://holepunch.to): the
  distributed hash table that lets the app and the gateway find each other and connect.
- [**Bare**](https://github.com/holepunchto/bare-kit) by Holepunch: the small JavaScript runtime
  that runs HyperDHT inside the apps.
- The [**Noise Protocol Framework**](https://noiseprotocol.org): the encryption the connection uses.

And beyond peer to peer: [Hermes Agent](https://github.com/NousResearch/hermes-agent) by Nous
Research, which Angelos exists to talk to; [GPUI](https://www.gpui.rs) by Zed Industries for the
macOS app; and [UniFFI](https://github.com/mozilla/uniffi-rs) by Mozilla for sharing the Rust core
with Kotlin and Swift.

## License

[MIT](LICENSE). Third-party components keep their own licenses; they are listed in
`apps/desktop/Support/THIRD_PARTY_NOTICES.txt`, `apps/android/THIRD_PARTY_NOTICES.md` and
`apps/ios/THIRD_PARTY_NOTICES.md`. The bundled fonts are Google Sans (OFL-1.1) and JetBrains Mono
(Apache-2.0); the icons are Lucide (ISC).
