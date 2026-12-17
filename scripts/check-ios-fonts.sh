#!/usr/bin/env bash
# Check the iOS app's fonts: Google Sans and JetBrains Mono, the same files as desktop and Android.
#
#   scripts/check-ios-fonts.sh
#
# Fails when:
#   * a face in apps/ios/Angelos/Model/Typography.swift (`AppFontFace`) has no file in
#     apps/desktop/assets/fonts, or the file's PostScript name (name table, ID 6) differs;
#   * apps/ios/Support/Angelos-Info.plist's `UIAppFonts` is not exactly those files, in that order;
#   * the Xcode project does not bundle each of them, and the licence texts, from desktop's folder
#     (one copy of each file: no .ttf or .otf may live under apps/ios);
#   * an app view (apps/ios/Angelos/**/*.swift outside DesignSystem.swift) sets a system font:
#     a system text style or `.system(...)` font, `.monospaced()`, `.fontDesign`, `.fontWeight`,
#     `.bold()`, `.italic()`, `Font.weight(...)`, a `UIFont` system font or `UIFont(name:)`.
#     Views take their fonts from `AppFont`; SF Symbols on their own take `AppFont.symbol`.
#
# Needs python3 (standard library only). Runs in scripts/test-swift-linux.sh.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

for arg in "$@"; do
    case "$arg" in
        -h|--help) sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done

exec python3 -I - "$ROOT" <<'PY'
import plistlib
import re
import struct
import sys
from pathlib import Path

root = Path(sys.argv[1])
ios = root / "apps/ios"
fonts_dir = root / "apps/desktop/assets/fonts"
licences = ["GoogleSans-OFL.txt", "JetBrainsMono-LICENSE.txt"]
errors = []


def postscript_name(path):
    data = path.read_bytes()
    count = struct.unpack(">H", data[4:6])[0]
    for i in range(count):
        tag, _, offset, _ = struct.unpack(">4sIII", data[12 + 16 * i: 28 + 16 * i])
        if tag != b"name":
            continue
        _, records, strings = struct.unpack(">HHH", data[offset: offset + 6])
        for r in range(records):
            pid, _, lang, nid, length, at = struct.unpack(">HHHHHH", data[offset + 6 + 12 * r: offset + 18 + 12 * r])
            if nid == 6 and pid == 3 and lang == 0x409:
                return data[offset + strings + at: offset + strings + at + length].decode("utf-16-be")
    return None


# The faces, as the model names them.
typography = (ios / "Angelos/Model/Typography.swift").read_text()
enum = re.search(r"enum AppFontFace\b.*?\{(.*?)\n\}", typography, re.S)
faces = re.findall(r'^\s*case \w+ = "([^"]+)"', enum.group(1), re.M) if enum else []
if not faces:
    errors.append("no `case … = \"PostScript-Name\"` found in AppFontFace (Model/Typography.swift)")

# Each face is one of desktop's files, under its PostScript name.
for face in faces:
    path = fonts_dir / f"{face}.ttf"
    if not path.is_file():
        errors.append(f"missing {path.relative_to(root)}")
        continue
    name = postscript_name(path)
    if name != face:
        errors.append(f"{path.relative_to(root)}: PostScript name is {name!r}, AppFontFace says {face!r}")
for licence in licences:
    if not (fonts_dir / licence).is_file():
        errors.append(f"missing {(fonts_dir / licence).relative_to(root)}")

# Registered in Info.plist, exactly and in order.
with open(ios / "Support/Angelos-Info.plist", "rb") as fh:
    registered = plistlib.load(fh).get("UIAppFonts")
expected = [f"{face}.ttf" for face in faces]
if registered != expected:
    errors.append(f"Angelos-Info.plist UIAppFonts is {registered}, expected {expected}")

# Bundled by the Angelos target from desktop's folder, not copied.
pbx = (ios / "Angelos.xcodeproj/project.pbxproj").read_text()
resources = re.search(r"/\* Resources \*/ = \{\s*isa = PBXResourcesBuildPhase;.*?files = \((.*?)\);", pbx, re.S)
resource_files = resources.group(1) if resources else ""
for name in expected + licences:
    ref = re.search(
        r'(\w{24}) /\* ' + re.escape(name) + r' \*/ = \{isa = PBXFileReference;[^}]*path = "\.\./desktop/assets/fonts/'
        + re.escape(name) + r'"; sourceTree = SOURCE_ROOT; \};', pbx)
    if not ref:
        errors.append(f"project.pbxproj: no file reference to ../desktop/assets/fonts/{name}")
        continue
    build = re.search(r"(\w{24}) /\* " + re.escape(name) + r" in Resources \*/ = \{isa = PBXBuildFile; fileRef = "
                      + ref.group(1), pbx)
    if not build or build.group(1) not in resource_files:
        errors.append(f"project.pbxproj: {name} is not in the Angelos target's Resources phase")
copies = sorted(p for p in ios.rglob("*") if p.suffix.lower() in (".ttf", ".otf"))
for copy in copies:
    errors.append(f"{copy.relative_to(root)}: a second copy; reference apps/desktop/assets/fonts instead")

# No system fonts in the app's views.
styles = r"(?:largeTitle|title|title2|title3|headline|body|callout|subheadline|footnote|caption|caption2)"
rules = [
    (re.compile(r"\.font\((?:[^()]|\([^()]*\))*?\B\." + styles + r"\b"), "a system text style"),
    (re.compile(r"\bFont\.(?:" + styles[3:-1] + r"|system|custom)\b"), "a system Font"),
    (re.compile(r"\.system\("), "a .system(...) font"),
    (re.compile(r"\.monospaced\("), ".monospaced() (SF Mono)"),
    (re.compile(r"\.font(?:Design|Width)\("), ".fontDesign/.fontWidth"),
    (re.compile(r"\.fontWeight\("), ".fontWeight (use the face's own weight)"),
    (re.compile(r"\.(?:bold|italic)\("), ".bold()/.italic() (use the face's own weight or slant)"),
    (re.compile(r"\.weight\("), "Font.weight (use AppFont.ui(style, weight))"),
    (re.compile(r"\bUIFont\.(?:systemFont|boldSystemFont|italicSystemFont|monospacedSystemFont|monospacedDigitSystemFont|preferredFont)\b"),
     "a UIFont system font"),
    (re.compile(r"\bUIFont\(name:"), "UIFont(name:) (use AppFont.uiFont)"),
]
allowed = {ios / "Angelos/DesignSystem.swift"}
for path in sorted((ios / "Angelos").rglob("*.swift")):
    if path in allowed:
        continue
    for number, line in enumerate(path.read_text().splitlines(), 1):
        # Leave out comments (a `//` after a quote may be inside a string: keep that line whole).
        before, sep, _ = line.partition("//")
        code = before if sep and '"' not in before else line
        for rule, what in rules:
            if rule.search(code):
                errors.append(f"{path.relative_to(root)}:{number}: {what}: {line.strip()}")

if errors:
    print("\n".join(errors), file=sys.stderr)
    print(f"check-ios-fonts: {len(errors)} problem(s)", file=sys.stderr)
    sys.exit(1)
print(f"iOS fonts: {len(faces)} faces from apps/desktop/assets/fonts registered and bundled; no system fonts in the views.")
PY
