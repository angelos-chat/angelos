# Hermes P2P Invite Protocol v1 & Native Worklet IPC

This document specifies the `hermes-p2p-v1:` single-use invite protocol (Appendix A of the P2P
pairing plan), the `hermes-p2p://pair` pairing link & QR envelope (v1), and the binary IPC framing
between `core/src/p2p/` (Rust) and `p2p-worklet/` (Bare Kit). Golden test vectors live in
[`../core/tests/fixtures/p2p-invite-vectors.json`](../core/tests/fixtures/p2p-invite-vectors.json)
and
[`../core/tests/fixtures/p2p-pairing-link-vectors.json`](../core/tests/fixtures/p2p-pairing-link-vectors.json)
(both owned by `hermes-p2p` and copied byte-for-byte), and are verified by Rust
(`core/tests/p2p.rs`, `core/tests/p2p_pairing_input.rs`), Node
(`p2p-worklet/test/protocol.test.mjs`), Swift (`apps/ios/AngelosTests/`), and Kotlin
(`apps/android/model/`).

## 1. Invite code format

```
hermes-p2p-v1:<base64url_nopad(payload_json)>.<base64url_nopad(sha256("hermes-p2p-v1:" + body)[0..4])>
```

- **Code encoding & length unit:** Invite codes must contain ASCII characters only (`0x00`–`0x7F`;
  non-ASCII characters anywhere in the outer string are rejected as `bad_encoding` before the
  length check). For ASCII input, bytes, Unicode scalar values, and UTF-16 code units are
  identical; the 4096-character limit (`too_long`) applies to the raw ASCII code string (and after
  stripping ASCII whitespace).
- **Prefix:** exact lowercase ASCII `hermes-p2p-v1:`.
- **Whitespace:** parsers strip ASCII whitespace (`\t`, `\n`, `\v`, `\f`, `\r`, ` `) before parsing
  so multi-line chat/SMS wraps paste cleanly.
- **Base64url:** RFC 4648 §5 alphabet (`A-Z`, `a-z`, `0-9`, `-`, `_`), **no `=` padding**, canonical
  encoding only (non-zero trailing pad bits rejected).
- **Checksum:** first 4 bytes of `SHA-256(("hermes-p2p-v1:" + body).encode("ascii"))` encoded as 6
  unpadded base64url characters, verified in constant time **before** base64url decoding or JSON
  parsing.

### Payload JSON schema & normative parsing rules

Strict RFC 8259 UTF-8 JSON object matching `hermes-p2p` (`src/state.mjs` and `src/invite.mjs`, and legacy `hermes` `lib/p2p.py` / `p2p-sidecar/invite.mjs`):

- **UTF-8 & BOM:** Invite payloads are decoded strictly as UTF-8 with no BOM stripping. A leading
  UTF-8 BOM (`0xEF 0xBB 0xBF`) is rejected as `bad_json`.
- **Strict RFC 8259 JSON:** Non-standard constants (`NaN`, `Infinity`, `-Infinity`), overflowing
  floats (`1e400`, `-1e400`), integers outside IEEE-754 finite double range (`> ~1.7977e308`,
  e.g. ≥310 digits) anywhere other than top-level `v`/`e`, nesting deeper than 32 levels
  (including in unknown fields and overwritten duplicate-key values at their real depth), and lone
  UTF-16 surrogates (`U+D800`–`U+DFFF`) in any key or string value are rejected as `bad_json`.
  Duplicate keys at any depth are rejected as `duplicate_key`. Unknown top-level keys are ignored
  for forward compatibility (subject to the JSON rules above).
- **Error-reporting precedence (when a payload has multiple errors):**
  1. Outer framing & encoding: `bad_encoding` (non-ASCII anywhere in outer string) → `too_long`
     (> 4096 ASCII bytes) → `bad_prefix` → `bad_format` → `bad_checksum` → `bad_encoding`
     (base64url / UTF-8).
  2. Strict JSON value validity (`bad_json`): syntax, BOM, `NaN`/`Infinity`, non-finite numbers
     (`1e400`, integers `> ~1.7977e308` outside top-level `v`/`e`), lone surrogates, nesting > 32
     (including overwritten duplicate-key values at their real depth).
  3. Duplicate keys (`duplicate_key`) at any depth — takes precedence over root-type and
     schema/field checks (e.g. `[{"a":1,"a":2}]`, `{"v":1.0,"v":1,…}`, and
     `{"v":<≥310-digit int>,"v":1,…}` → `duplicate_key`), while `bad_json` takes precedence over
     `duplicate_key` (e.g. lone surrogate + duplicate key, duplicate key + `1e400`, or an
     overwritten nested value pushing depth > 32 → `bad_json`).
  4. Root type (`bad_json` if parsed root is not a JSON object) → schema validation: version `v`
     (`bad_field` if missing/non-integer literal, `unsupported_version` if integer `!= 1` — checked
     before `s`/`t`/`e`/`n`/`b`, so `{"v":2,"e":1.0,…}` → `unsupported_version`), then `s`, `t`,
     `e`, `n`, `b` (`bad_field`).
- **Integer version & expiry:** `v` and `e` must be JSON integer literals (fractional/exponent
  forms such as `1.0` or `1e0` return `bad_field`). Any integer `v != 1` — including arbitrarily
  large integers `> 2^53` — returns `unsupported_version`; any integer `e` outside `1..2^53-1`
  (including ≥310-digit integers) returns `bad_field`.
- **ASCII-only digits:** IPv4 octets and ports in bootstrap entries (`b`) accept ASCII digits
  `0-9` only (non-ASCII Unicode decimal digits return `bad_field`).
- **Printable text rule (`n` and device labels):** Both invite name hints (`n`, 1–64 Unicode
  scalar values, non-blank after trimming ASCII space `U+0020`) and device labels (`0..=128`
  Unicode scalar values) reject Unicode General Categories `Cc`, `Cf`, `Cs`, `Co`, `Cn`, `Zl`,
  `Zp`, and every non-ASCII `Zs` (allowing ASCII space `U+0020` only). Because category `Cn`
  (unassigned) varies across runtime Unicode tables (Python `unicodedata` vs Node ICU vs Rust
  `icu_properties`), stored device labels degrade/strip unrecognized characters rather than
  failing closed, while invite `n` validation remains strict.
- **Canonical error classes:** `too_long`, `bad_prefix`, `bad_format`, `bad_checksum`,
  `bad_encoding`, `bad_json`, `duplicate_key`, `unsupported_version`, `bad_field`.

| Field | Required | Type / Constraints |
|---|---|---|
| `v` | yes | JSON integer literal, must equal `1` (any other integer literal, including `> 2^53` → `unsupported_version`; non-integer like `1.0` → `bad_field`) |
| `s` | yes | 64 lowercase hex characters — Hermes server's HyperDHT Noise/Ed25519 public key |
| `t` | yes | 43 unpadded base64url chars decoding to exactly 32 random bytes (bearer secret) |
| `e` | yes | positive safe JSON integer literal (`1 <= e <= 2^53 - 1`) Unix timestamp in seconds (any integer outside range, including ≥309-digit integers, or non-integer → `bad_field`; expiry hint only, server is authoritative) |
| `n` | no | optional display-name hint (`1..=64` Unicode scalar values, non-blank after trimming ASCII space; rejects Unicode categories `Cc`, `Cf`, `Cs`, `Co`, `Cn`, `Zl`, `Zp`, and non-ASCII `Zs`) |
| `b` | no | optional non-empty array of `<= 8` bootstrap node strings matching `<ipv4>:<port>`, `<host>:<port>`, or `<ipv4>@<host>:<port>` (`1 <= port <= 65535`, ASCII digits `0-9` only, no whitespace/control chars). Absent means HyperDHT public defaults. |

## 2. Key derivation (HKDF-SHA256 + Ed25519)

Using HKDF-SHA256 (RFC 5869) with `IKM = t` (32 bytes) and `salt = b"hermes-p2p-invite-v1"`:

| Info (ASCII) | Length | Purpose |
|---|---|---|
| `keypair` | 32 bytes | Ed25519 seed for the invite HyperDHT listener keypair (`DHT.keyPair(seed)` / RFC 8032 via `ring::signature::Ed25519KeyPair::from_seed_unchecked`) |
| `auth` | 32 bytes | Redemption bearer token; sent base64url-nopad on the invite stream; server stores `SHA-256(auth)` hex |
| `id` | 16 bytes | Invite identifier (32 lowercase hex chars), displayed in previews and `hermes-p2p [--instance NAME] list` |

## 3. Redemption wire exchange

1. Client normalises the pairing input via the shared resolver (`core/src/p2p/pairing_input.rs`,
   accepting either a `hermes-p2p://pair?code=<invite>` link or a raw `hermes-p2p-v1:` code so any
   previewed link redeems identically), generates a fresh 32-byte OS-CSPRNG device seed, persists it
   in the platform key store (`p2p-key/<id>`) **before** opening the invite stream, and dials
   `listener_key` over HyperDHT using the device keypair (explicit `keyPair`, `pool: null`,
   `reusableSocket: false`).
2. Client sends one newline-terminated UTF-8 JSON line (`<= 1024` bytes) and half-closes (`EOF`):
   ```json
   {"v":1,"s":"<server_key_hex>","auth":"<base64url_nopad(auth)>"}
   ```
3. Server verifies `v == 1`, `s == server_key`, `SHA-256(decode(auth))` in constant time, expiry,
   and single-use atomic redemption; admits `stream.remotePublicKey` to its device allow-list; and
   replies with one newline-terminated JSON line:
   - Success: `{"ok":true,"label":"<assigned-label>"}`
   - Failure: `{"ok":false,"error":"invalid|expired|used|busy|bad_request"}`
4. Failure handling:
   - Pre-send dial failure or definite server reject (`invalid|expired|used|busy|bad_request`):
     client deletes the provisional device seed and does not save a gateway. On `used`, the core
     error adds: `"If you didn't use it, run hermes-p2p list on the server and unpair devices you don't recognise."`
   - Ambiguous post-send timeout, abrupt close, or garbled reply: client saves the gateway with
     `p2p_pending = true` and keeps the device seed so connecting to `s` automatically confirms
     admission and clears `p2p_pending`.

## 4. Binary IPC framing (`core/src/p2p/` ↔ `p2p-worklet/`)

Every message over `Bare.IPC` (Android / iOS) or stdin/stdout pipes (macOS desktop) uses a 9-byte big-endian header:

```
[type: u8][stream_id: u32be][len: u32be][payload: len bytes]
```

| Type | Code | `stream_id` | Payload |
|---|---|---|---|
| `CONTROL` | `0x01` | `0` | UTF-8 JSON (`proto: 1`): `ready`, `open`, `opened`, `open_error`, `suspend`, `suspended`, `resume`, `resumed` (lifecycle pairs require and echo positive monotonic `req_id`), `close_gateway`, `ping`, `pong`, `fatal` |
| `DATA` | `0x02` | `> 0` | Raw stream bytes (`<= 64 KiB`) |
| `EOF` | `0x03` | `> 0` | Empty (half-close) |
| `RESET` | `0x04` | `> 0` | Optional UTF-8 reason |
| `WINDOW_UPDATE` | `0x05` | `> 0` | `u32be` credit increment |

- **Lifecycle correlation (`proto: 1`):** `suspend` and `resume` control messages **must** carry a
  positive monotonic integer `req_id`, and `suspended` / `resumed` acknowledgements **must** echo
  that exact `req_id` (acks missing or mismatching `req_id` are ignored by the host). `proto` stays
  `1` because the worklet bundle always builds and ships in lockstep with the app binary.
- **Flow control:** 256 KiB initial per-stream window, 64 KiB max frame payload, 64 KiB refill
  threshold, 8 MiB global worklet buffer cap; UDX stream pauses on credit exhaustion or IPC
  backpressure.
- **Multi-identity isolation:** one shared Bare Kit worklet per process; one `HyperDHT` instance
  per distinct bootstrap list; every `dht.connect` supplies the gateway's device `keyPair`
  explicitly with `pool: null` and `reusableSocket: false`.
- **Managed-heap zeroisation note:** Rust stores raw device seeds and invite secrets in
  `Zeroizing` buffers, and `worklet-core.cjs` zeroes the decoded `seedBuf` after `DHT.keyPair`,
  but `device_seed` hex copies serialized into IPC JSON frames and crossing managed JS/Swift/Kotlin
  heaps cannot be deterministically zeroised by those runtimes.

### Desktop stdio transport (`p2p-worklet/src/index-stdio.cjs`)

The macOS desktop app (`apps/desktop/`) runs the worklet as an isolated child process using the
pinned Holepunch `bare` CLI (`p2p-worklet/bare-runtime.json`, bundled beside `p2p-worklet.bundle`
and its darwin `.bare` addons by `scripts/build-p2p-worklet.sh --target desktop`, or `node` in
portable tests).

- **Streams & logging:** The host writes frames to the child's stdin and reads frames from stdout
  (`bare-pipe` `Pipe(0)` / `Pipe(1)` under Bare; `process.stdin` / `process.stdout` under Node)
  using the exact 9-byte framing above. Stdout is strictly reserved for binary IPC frames; all
  `console.*` output is redirected to stderr before loading `hyperdht`.
- **Termination:** Closing stdin (EOF) triggers `host.shutdown()` and exits with status `0` (with
  a 2 s hard-exit fallback). Framing errors or uncaught exceptions emit a `fatal` control frame
  and exit with status `1`.
- **Reserved native-lifecycle control ops (stdio only):** Because a child process has no Bare Kit
  `Bare.on('suspend' | 'resume')` hooks, the desktop host sends OS sleep/wake transitions as
  `CONTROL` frames (`stream_id = 0`, UTF-8 JSON payload `<= 128` bytes):
  - `{"op":"__native_suspend","proto":1}`
  - `{"op":"__native_resume","proto":1}`
  These ops drive `worklet-core.cjs`'s serialized DHT suspend/resume loop with `emitAck: false`
  (they never emit `suspended` / `resumed` acknowledgements and never interfere with regular
  `req_id`-correlated IPC `suspend`/`resume` requests). They are enabled only when
  `createWorkletHost` is configured with `allowNativeLifecycleControl: true` (`index-stdio.cjs`)
  and are ignored on Bare Kit (`index.cjs`).

## 5. Pairing link & QR envelope (v1 — normative)

Canonical cross-language test vectors live in
[`../core/tests/fixtures/p2p-pairing-link-vectors.json`](../core/tests/fixtures/p2p-pairing-link-vectors.json)
(verbatim copy of `hermes-p2p/test/p2p-pairing-link-vectors.json`, SHA-256
`9871d43d643f0f2b8b034c636d994df6dec82f2cbc751abc71d83adad029ad39`). CLI-generated QR image fixtures
for app round-trip testing live in [`../core/tests/fixtures/qr/`](../core/tests/fixtures/qr/).

### Canonical writer format

Writers emit the exact lowercase URI with an empty path and the Invite Protocol v1 code verbatim
(its alphabet `A-Za-z0-9-_.:` is legal in a URI query without percent-encoding):

```text
hermes-p2p://pair?code=<invite>
```

There is no link-level version parameter: the inner invite carries its own version
(`hermes-p2p-v1:`), and an incompatible future link envelope MUST use a new host.

### Grammar & reader entry points

All native apps share the single Rust/UniFFI parser in `core/src/p2p/pairing_input.rs`, returning
`P2pPairingInput { secret: Arc<P2pInviteSecret>, preview: P2pInvitePreview, from_link }` where
`P2pInviteSecret` is an opaque UniFFI object whose `Display` and `Debug` implementations always
redact the bearer code across Rust, Swift, and Kotlin (pass it directly to
`redeem_p2p_invite_secret`, or call `reveal()` only when the canonical string is explicitly
required):

- **General pairing input parser (`parse_p2p_pairing_input`, `parse_p2p_pairing_input_at`):** for
  in-app QR scanners, paste, and screenshot/photo import. Accepts a `hermes-p2p://pair` link
  (`from_link = true`) OR a raw `hermes-p2p-v1:` invite code (`from_link = false`).
- **Link-only parser (`parse_p2p_pair_link`, `parse_p2p_pair_link_at`):** for OS custom-scheme
  deep-link handlers. Accepts only a `hermes-p2p://pair` link (`from_link = true`); raw
  `hermes-p2p-v1:` codes are rejected as `not_hermes`.
- `parse_p2p_invite`, `parse_p2p_invite_at`, `P2pInviteErrorKind`, and `p2p-invite-vectors.json`
  remain unchanged.

### Error classes & normative precedence

All parser errors map to five closed `P2pPairingInputError` classes. Error messages MUST be fixed
strings and MUST NEVER echo the input or invite secret:

| Error Class | UniFFI Variant | Meaning |
|---|---|---|
| `not_hermes` | `NotHermes` | Empty input, non-`hermes-p2p:` scheme (and not a raw `hermes-p2p-v1:` code in the general parser), or a raw code passed to the link-only parser. |
| `too_long` | `TooLong` | Input exceeds the pre-parse cap of **16,384 UTF-8 bytes** (16 KiB) after trimming outer ASCII whitespace. |
| `malformed_link` | `MalformedLink` | Any syntax violation on a `hermes-p2p:` URI: non-ASCII, control characters, embedded whitespace, `#fragment` (including empty `#`), opaque form (`hermes-p2p:pair`) or missing `//`, userinfo (`@`), port (`:`), invalid host syntax, extra path beyond empty or single `/`, missing/empty/valueless/duplicate `code`, percent-encoded `code` key (`%63ode`), empty query segment or key, literal `+`, malformed `%` escape, or percent-encoded non-ASCII/control/whitespace inside `code`. |
| `unsupported_link` | `UnsupportedLink` | An otherwise syntactically well-formed `hermes-p2p://<host>[/]?...&code=<printable-ascii>` URI whose ASCII-lowercased host is valid hostname syntax other than `pair` (advises updating Angelos). |
| `invite:<class>` | `Invite { kind: P2pInviteErrorKind, .. }` | Inner Invite Protocol v1 failure matching section 1 (`bad_prefix`, `bad_format`, `bad_checksum`, `bad_encoding`, `bad_json`, `duplicate_key`, `unsupported_version`, `bad_field`, `too_long`), mapped to fixed non-echoing messages. |

Strict evaluation order (total precedence: `not_hermes` / `too_long` → `malformed_link` →
`unsupported_link` → `invite:<class>`):

1. **Outer trim:** Strip leading and trailing ASCII whitespace (`0x09`–`0x0D`, `0x20`, i.e.,
   `[ \t\r\n\v\f]`; non-ASCII whitespace such as `U+00A0` NBSP, `U+3000`, and `U+FEFF` BOM MUST NOT
   be trimmed). If empty → `not_hermes`.
2. **Pre-parse cap:** If the UTF-8 byte length of the trimmed string exceeds `16384` → `too_long`.
3. **Dispatch:**
   - If the trimmed string starts with ASCII case-insensitive `hermes-p2p:` → continue to step 4.
   - Else if using the general input parser AND the trimmed string starts with exact lowercase
     `hermes-p2p-v1:` → validate directly with Invite Protocol v1 (step 8) with `from_link = false`
     and `canonical_code` equal to the ASCII-whitespace-stripped invite code.
   - Else → `not_hermes`.
4. **Character set & fragment (`malformed_link`):** Every byte in the trimmed link MUST be printable
   non-space ASCII (`0x21`–`0x7E`, rejecting non-ASCII, controls, `0x7F` DEL, and embedded
   whitespace), and `#` MUST NOT appear anywhere (even a trailing empty `#`) → else `malformed_link`.
5. **Authority & path (`malformed_link`):** After the 11-byte `hermes-p2p:` scheme, `//` is
   mandatory (opaque `hermes-p2p:pair` and single-slash forms → `malformed_link`). Split at the
   first `?` into `authority_and_path` and optional `query`, then split `authority_and_path` at the
   first `/` into `authority` and `path`. `authority` MUST be 1–253 ASCII bytes without `@`
   (userinfo) or `:` (port), composed of `.`-separated labels of 1–63 bytes each matching
   `^[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?$` (rejecting underscores, leading/trailing hyphens,
   empty labels, and IPv6 bracket literals), and `path` MUST be empty `""` or `"/"` (rejecting
   `"//"` and any subpath) → else `malformed_link`.
6. **Query syntax & `code` parameter (`malformed_link` — runs BEFORE host dispatch):** `query` MUST
   be present and non-empty (`malformed_link`). Split on `&`; every segment MUST be non-empty
   (rejecting leading `&`, `&&`, and trailing `&`) and split at its first `=` into a non-empty
   `raw_key` and optional `raw_val`. Both `raw_key` and `raw_val` MUST reject literal `+` and
   malformed `%` escapes (anything not followed by two ASCII hex digits `[0-9A-Fa-f]`).
   Percent-decode `raw_key` once as raw bytes:
   - If `raw_key === "code"` (exact lowercase literal): `raw_val` MUST be present and non-empty, and
     `code` MUST appear at most once (duplicates → `malformed_link`). Percent-decode `raw_val`
     **exactly once** (`%3A`/`%3a`, `%2B`/`%2b`, etc. accepted); every decoded byte MUST be
     printable non-space ASCII (`0x21`–`0x7E`, rejecting percent-encoded non-ASCII, controls, `0x7F`
     DEL, and whitespace).
   - Otherwise: if the decoded key bytes equal ASCII `code` (e.g., `%63ode`, whether alone,
     valueless, or alongside a literal `code`) → `malformed_link`. All other syntactically valid
     unknown parameters (including uppercase `CODE`, empty values, `=` inside values, and arbitrary
     raw byte `%XX` escapes such as `%FF` or `%00` without UTF-8 validation) are **ignored**
     (clients MUST NOT act on them).
   - Exactly one literal `code` parameter MUST have been parsed → else `malformed_link`.
7. **Host dispatch (`unsupported_link`):** ASCII-lowercase `authority`. Only after steps 4–6
   succeed: if the host is not `pair` → `unsupported_link` (runs BEFORE inner invite validation so
   future envelopes on new hosts report `unsupported_link` rather than `invite:*`).
8. **Inner invite validation (`invite:<class>`):** Pass the single-decoded `code` (or trimmed raw
   invite) to Invite Protocol v1 (section 1: 4096-byte cap, checksum, strict JSON, schema). Any
   Invite Protocol v1 error `<class>` maps to `invite:<class>` with a fixed non-echoing message.

### QR code envelope & capacity

- **Payload:** The QR symbol encodes the canonical link `hermes-p2p://pair?code=<invite>` in
  **Byte mode** (UTF-8 / ASCII bytes).
- **Encoding policy:** Smallest QR Code Model 2 version (1–40) that fits at Error Correction Level
  **L**, then `boostEcl` (`M`/`Q`/`H`) within that version, with a standard **4-module** light quiet
  zone on all four sides.
- **Capacity bound:** QR Code Model 2 Version 40 ECC-L holds at most **2,953 bytes** in Byte mode
  (`23`-byte prefix + up to `2,930`-byte invite code). Valid invites up to 4,096 bytes whose link
  exceeds 2,953 bytes fall back to text invite codes rather than animated/multi-part QRs.

### Security considerations (custom URL scheme residual risk)

Custom URL schemes (`hermes-p2p://`) on iOS, Android, and macOS are not cryptographically bound to a
single application: any locally installed app can register the same scheme and intercept links
dispatched via an OS camera app or browser. Because a pairing link carries a live single-use bearer
invite secret granting persistent owner access once redeemed:

- Clients **MUST never auto-redeem** on link open, QR scan, image import, or paste. Every entry
  point validates offline and opens an explicit confirmation showing the server fingerprint,
  unverified name hint, expiry/clock-skew advice, and custom bootstrap notice; external deep links
  also display an external-origin warning banner.
- The invite code and secret **MUST never** appear in logs, error messages, modal identifiers,
  saved/restored state, intents, notifications, or analytics.
- **Android OS custom-scheme residual risks & limits:** Depending on the Android build, privileged
  system logs (`ActivityTaskManager` / ADB logcat) may record the incoming `ACTION_VIEW` URI,
  including its query string, when dispatching an external `hermes-p2p://` intent; this occurs
  outside the app's control. Android's `IntentFilter` scheme matching is also case-sensitive, so an
  uppercase `HERMES-P2P://...` link will not be dispatched by the OS (the CLI always emits
  lowercase, while in-app QR scan, photo import, and paste remain ASCII case-insensitive per the
  grammar above).
- Operators should prefer the **in-app QR scanner** (which reads the QR directly without invoking OS
  URL routing), clear terminal scrollback after pairing, and run `hermes-p2p list` / `unpair` on the
  server if an unused invite unexpectedly reports "already used".
