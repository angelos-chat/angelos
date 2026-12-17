# CLI-Generated QR Pairing Fixtures

These QR code images (`*.png`) and their corresponding canonical pairing links (`*.link.txt`) are
verbatim, byte-for-byte copies of the CLI-generated fixtures owned by `hermes-p2p` for cross-repo
app QR decode round-trip tests (iOS Vision, Android ZXing, macOS `rqrr`/Vision).

## Provenance

- **Contract owner repo:** `hermes-p2p`
- **Source branch:** `feat/qr-pairing`
- **Source path:** `test/qr-fixtures/*.png` and `test/qr-fixtures/*.link.txt`
- **Source commit:** `63d53d2` (fixtures generated in `a643dc8`)
- **Encoder parameters:** QR Code Model 2, Byte mode, smallest version at ECC-L with `boostEcl`,
  4-module light quiet zone, rendered at 8 px/module PNG.

## Files & SHA-256

| Fixture | QR Version / Size / ECC | PNG SHA-256 | Link SHA-256 |
|---|---|---|---|
| `minimal` | v10 · 57×57 · L | `560f5cb8fa203fa7ad6b058981ad143971e1fd3556fe2e82dc18ed1efdbcf11c` | `2e341798dd948b8d1d4f5172b41e4a3686a35be500a4bb7069c7fe8f75123899` |
| `unicode-name` | v11 · 61×61 · L | `ab13c0f8f6cf39479bc73a2b2c4c683d81961675e5842c8e3205b02dc89b5c38` | `e117f4a48c53b24137e56b9336d7d3ce166793d674ab718a59abc5ee79278156` |
| `bootstrap` | v12 · 65×65 · L | `4afdeb65ed2791a7a955ba6068c307c0cb6e0d745d9facf2350a649f311872fb` | `986589e46a0a03fc27d6bab2e639ee0550387d234b2f84dc2a6f2eb4257db8ff` |
| `version-15` | v15 · 77×77 · L | `9449f71e16cc284b7454cb9a7a6b203fa2e14972520fc023ac58eb7b9fbc4fad` | `a8c136134bc082bbc8c97e04590d0ea813c5b4dfb05097e1400b8e0dd03b32b9` |

Do not regenerate or edit these files in `hermes-native`; update them by copying verbatim from
`hermes-p2p/test/qr-fixtures/`.
