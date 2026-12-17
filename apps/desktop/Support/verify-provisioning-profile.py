#!/usr/bin/env python3
"""Validates a decoded macOS Developer ID provisioning profile plist and renders the
Angelos app entitlements plist from Support/Angelos-DeveloperID.entitlements.in.

Called by apps/desktop/package-angelos.sh after `security cms -D -i <profile>`.
Run `--self-test` on any host to verify all validation and template-rendering cases.
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import plistlib
import re
import tempfile
from pathlib import Path

TEAM_ID_RE = re.compile(r"^[A-Z0-9]{10}$")
SHA1_RE = re.compile(r"^[0-9A-Fa-f]{40}$")
BUNDLE_ID_RE = re.compile(r"^[A-Za-z0-9.-]+$")

# Narrow allowlist of unrestricted macOS Hardened Runtime entitlements that Apple Developer ID
# provisioning profiles omit from their Entitlements dictionary (D9). Keep strictly limited to the
# exact boolean entitlement(s) Angelos needs; any other entitlement missing from the profile is
# rejected.
HARDENED_RUNTIME_ALLOWED: dict[str, object] = {
    "com.apple.security.device.camera": True,
}


def _as_utc(value: dt.datetime) -> dt.datetime:
    if value.tzinfo is None:
        return value.replace(tzinfo=dt.timezone.utc)
    return value.astimezone(dt.timezone.utc)


def _group_allows(pattern: str, team_id: str, desired: str) -> bool:
    """True only when `pattern` is the exact group or `<TEAM_ID>.*`."""
    return pattern == desired or pattern == f"{team_id}.*"


def _entitlement_allowed(
    key: str,
    claimed: object,
    profile_entitlements: dict[str, object],
    team_id: str,
) -> bool:
    """Checks whether `profile_entitlements` (or the narrow Hardened Runtime allowlist) permits
    emitting `(key, claimed)`."""
    if key not in profile_entitlements:
        if key in HARDENED_RUNTIME_ALLOWED:
            expected = HARDENED_RUNTIME_ALLOWED[key]
            return type(claimed) is type(expected) and claimed == expected
        return False
    allowed = profile_entitlements[key]
    if key == "keychain-access-groups":
        if (
            not isinstance(claimed, list)
            or not claimed
            or not all(isinstance(g, str) and g.strip() for g in claimed)
        ):
            return False
        if (
            not isinstance(allowed, list)
            or not allowed
            or not all(isinstance(g, str) and g.strip() for g in allowed)
        ):
            return False
        return all(
            any(_group_allows(pat.strip(), team_id, item.strip()) for pat in allowed)
            for item in claimed
        )
    if isinstance(allowed, bool) or isinstance(claimed, bool):
        return isinstance(allowed, bool) and isinstance(claimed, bool) and claimed is allowed
    if isinstance(allowed, str) and isinstance(claimed, str):
        return claimed.strip() == allowed.strip()
    if isinstance(allowed, list) and isinstance(claimed, list):
        return all(
            any(type(item) is type(a) and item == a for a in allowed)
            for item in claimed
        )
    return claimed == allowed


def verify_and_render(
    plist_bytes: bytes,
    bundle_id: str,
    cert_sha1: str,
    template_text: str,
    expected_team_id: str | None = None,
    now: dt.datetime | None = None,
) -> tuple[str, str]:
    """Verifies a decoded provisioning profile and returns `(team_id, rendered_entitlements)`."""
    if not bundle_id or not BUNDLE_ID_RE.match(bundle_id) or "*" in bundle_id:
        raise ValueError(f"invalid target bundle id: {bundle_id!r}")
    if not SHA1_RE.match(cert_sha1):
        raise ValueError(
            f"signing certificate fingerprint must be a 40-hex SHA-1 hash, got {cert_sha1!r}"
        )
    expected_sha1 = cert_sha1.upper()

    try:
        profile = plistlib.loads(plist_bytes)
    except Exception as exc:
        raise ValueError(f"decoded provisioning profile is not a valid plist: {exc}") from exc
    if not isinstance(profile, dict):
        raise ValueError("decoded provisioning profile top-level plist must be a dictionary")

    # 1. Require macOS platform ("OSX") and Developer ID distribution flags (TN3125).
    platforms = profile.get("Platform")
    if (
        not isinstance(platforms, list)
        or not platforms
        or not all(isinstance(p, str) for p in platforms)
        or "OSX" not in platforms
    ):
        raise ValueError(
            f"provisioning profile must declare Platform containing 'OSX' for macOS Developer ID, "
            f"got {platforms!r}"
        )

    if "ProvisionedDevices" in profile:
        raise ValueError(
            "provisioning profile contains ProvisionedDevices (development/ad-hoc profile); "
            "create a macOS Developer ID distribution profile with ProvisionsAllDevices = true"
        )
    if profile.get("ProvisionsAllDevices") is not True:
        raise ValueError(
            "provisioning profile must set ProvisionsAllDevices = true "
            "(macOS Developer ID distribution profile)"
        )

    # 2. Verify team identifier (either matching explicit TEAM_ID or read from the profile).
    team_ids = profile.get("TeamIdentifier")
    if not isinstance(team_ids, list) or not team_ids or not all(isinstance(t, str) for t in team_ids):
        raise ValueError("provisioning profile is missing a valid TeamIdentifier array")
    team_ids = [t.strip() for t in team_ids if t.strip()]
    if not team_ids:
        raise ValueError("provisioning profile TeamIdentifier array is empty")

    if expected_team_id:
        team_id = expected_team_id.strip()
        if not TEAM_ID_RE.match(team_id):
            raise ValueError(
                f"TEAM_ID {team_id!r} does not look like a 10-character Apple Team ID"
            )
        if team_id not in team_ids:
            raise ValueError(
                f"provisioning profile team {team_ids} does not match TEAM_ID {team_id!r}"
            )
    else:
        team_id = team_ids[0]
        if not TEAM_ID_RE.match(team_id):
            raise ValueError(
                f"provisioning profile TeamIdentifier {team_id!r} is not a 10-character Apple Team ID"
            )

    # 3. Verify required Entitlements allowances in the profile.
    entitlements = profile.get("Entitlements")
    if not isinstance(entitlements, dict):
        raise ValueError("provisioning profile is missing its Entitlements dictionary")

    ent_team = entitlements.get("com.apple.developer.team-identifier")
    if not isinstance(ent_team, str) or not ent_team.strip():
        raise ValueError(
            "provisioning profile Entitlements is missing string "
            "'com.apple.developer.team-identifier'"
        )
    if ent_team.strip() != team_id:
        raise ValueError(
            f"provisioning profile Entitlements com.apple.developer.team-identifier "
            f"{ent_team!r} does not match team {team_id!r}"
        )

    app_id = entitlements.get("com.apple.application-identifier")
    if not isinstance(app_id, str) or not app_id.strip():
        if isinstance(entitlements.get("application-identifier"), str):
            raise ValueError(
                "provisioning profile has iOS 'application-identifier' instead of macOS "
                "'com.apple.application-identifier'; create a macOS Developer ID profile"
            )
        raise ValueError(
            "provisioning profile Entitlements is missing 'com.apple.application-identifier'"
        )
    app_id = app_id.strip()
    expected_app_id = f"{team_id}.{bundle_id}"
    if "*" in app_id:
        raise ValueError(
            f"provisioning profile uses wildcard com.apple.application-identifier {app_id!r}; "
            f"create an explicit App ID for {bundle_id!r} ({expected_app_id})"
        )
    if app_id != expected_app_id:
        raise ValueError(
            f"provisioning profile com.apple.application-identifier {app_id!r} does not match "
            f"expected {expected_app_id!r}"
        )

    profile_groups = entitlements.get("keychain-access-groups")
    if (
        not isinstance(profile_groups, list)
        or not profile_groups
        or not all(isinstance(g, str) and g.strip() for g in profile_groups)
    ):
        raise ValueError(
            "provisioning profile Entitlements is missing a non-empty string array for "
            "'keychain-access-groups'"
        )
    if not any(_group_allows(g.strip(), team_id, expected_app_id) for g in profile_groups):
        raise ValueError(
            f"provisioning profile keychain-access-groups {profile_groups} does not permit "
            f"{expected_app_id!r} (expected {expected_app_id!r} or '{team_id}.*')"
        )

    # 4. Verify expiration date.
    expiration = profile.get("ExpirationDate")
    if not isinstance(expiration, dt.datetime):
        raise ValueError("provisioning profile is missing ExpirationDate")
    exp_utc = _as_utc(expiration)
    now_utc = _as_utc(now) if now is not None else dt.datetime.now(dt.timezone.utc)
    if exp_utc <= now_utc:
        raise ValueError(
            f"provisioning profile expired at {exp_utc.isoformat()} "
            f"(current UTC time: {now_utc.isoformat()})"
        )

    # 5. Verify signing certificate is included in DeveloperCertificates.
    certs = profile.get("DeveloperCertificates")
    if not isinstance(certs, list) or not certs or not all(isinstance(c, (bytes, bytearray)) for c in certs):
        raise ValueError("provisioning profile is missing DeveloperCertificates")
    profile_sha1s = sorted({hashlib.sha1(bytes(c)).hexdigest().upper() for c in certs})
    if expected_sha1 not in profile_sha1s:
        raise ValueError(
            f"signing certificate SHA-1 {expected_sha1} is not included in provisioning profile "
            f"DeveloperCertificates ({', '.join(profile_sha1s)})"
        )

    # 6. Render entitlements strictly from the template and confirm every emitted entitlement is
    # explicitly allowed by the profile's Entitlements dictionary.
    if "@TEAM_ID@" not in template_text or "@BUNDLE_ID@" not in template_text:
        raise ValueError("entitlements template must contain @TEAM_ID@ and @BUNDLE_ID@ placeholders")
    rendered = template_text.replace("@TEAM_ID@", team_id).replace("@BUNDLE_ID@", bundle_id)
    try:
        parsed = plistlib.loads(rendered.encode("utf-8"))
    except Exception as exc:
        raise ValueError(f"rendered entitlements is not a valid plist: {exc}") from exc
    if not isinstance(parsed, dict) or not parsed:
        raise ValueError("rendered entitlements must be a non-empty plist dictionary")

    for key, claimed in parsed.items():
        if not _entitlement_allowed(key, claimed, entitlements, team_id):
            raise ValueError(
                f"rendered entitlement {key!r} ({claimed!r}) is not allowed by provisioning "
                f"profile Entitlements"
            )

    if parsed.get("com.apple.application-identifier") != expected_app_id:
        raise ValueError("rendered entitlements failed com.apple.application-identifier check")
    if parsed.get("com.apple.developer.team-identifier") != team_id:
        raise ValueError("rendered entitlements failed com.apple.developer.team-identifier check")
    if parsed.get("keychain-access-groups") != [expected_app_id]:
        raise ValueError("rendered entitlements failed keychain-access-groups check")

    return team_id, rendered


def run_self_test() -> None:
    template_path = Path(__file__).resolve().parent / "Angelos-DeveloperID.entitlements.in"
    template_text = template_path.read_text(encoding="utf-8")
    now = dt.datetime(2026, 6, 1, 12, 0, 0, tzinfo=dt.timezone.utc)
    future = dt.datetime(2028, 6, 1, 12, 0, 0, tzinfo=dt.timezone.utc)
    past = dt.datetime(2025, 6, 1, 12, 0, 0, tzinfo=dt.timezone.utc)
    cert_bytes = b"synthetic-developer-id-certificate-der"
    cert_sha1 = hashlib.sha1(cert_bytes).hexdigest()
    other_sha1 = hashlib.sha1(b"other-cert").hexdigest()

    _DELETE = object()

    def make_profile(**overrides: object) -> bytes:
        base: dict[str, object] = {
            "Name": "Angelos Developer ID",
            "Platform": ["OSX"],
            "ProvisionsAllDevices": True,
            "TeamIdentifier": ["AS64UWLBLD"],
            "ExpirationDate": future,
            "DeveloperCertificates": [cert_bytes],
            "Entitlements": {
                "com.apple.application-identifier": "AS64UWLBLD.tech.route.macos.angelos",
                "com.apple.developer.team-identifier": "AS64UWLBLD",
                "keychain-access-groups": ["AS64UWLBLD.*"],
            },
        }
        for key, val in overrides.items():
            if val is _DELETE:
                base.pop(key, None)
            else:
                base[key] = val
        return plistlib.dumps(base)

    passed = 0

    # 1. Valid with explicit TEAM_ID, lowercase cert SHA-1, and TEAMID.* keychain group.
    team, rendered = verify_and_render(
        make_profile(),
        bundle_id="tech.route.macos.angelos",
        cert_sha1=cert_sha1.lower(),
        template_text=template_text,
        expected_team_id="AS64UWLBLD",
        now=now,
    )
    assert team == "AS64UWLBLD"
    ent = plistlib.loads(rendered.encode("utf-8"))
    assert ent == {
        "com.apple.application-identifier": "AS64UWLBLD.tech.route.macos.angelos",
        "com.apple.developer.team-identifier": "AS64UWLBLD",
        "com.apple.security.device.camera": True,
        "keychain-access-groups": ["AS64UWLBLD.tech.route.macos.angelos"],
    }
    passed += 1

    # 2. Valid when TEAM_ID is omitted (read from profile).
    team2, _ = verify_and_render(
        make_profile(),
        bundle_id="tech.route.macos.angelos",
        cert_sha1=cert_sha1.upper(),
        template_text=template_text,
        expected_team_id=None,
        now=now,
    )
    assert team2 == "AS64UWLBLD"
    passed += 1

    # 3. Valid with exact keychain-access-groups (no wildcard).
    team3, _ = verify_and_render(
        make_profile(
            Entitlements={
                "com.apple.application-identifier": "AS64UWLBLD.tech.route.macos.angelos",
                "com.apple.developer.team-identifier": "AS64UWLBLD",
                "keychain-access-groups": ["AS64UWLBLD.tech.route.macos.angelos"],
            }
        ),
        bundle_id="tech.route.macos.angelos",
        cert_sha1=cert_sha1,
        template_text=template_text,
        now=now,
    )
    assert team3 == "AS64UWLBLD"
    passed += 1

    def expect_fail(label: str, plist_data: bytes, expected_substr: str, **kwargs: object) -> None:
        nonlocal passed
        try:
            verify_and_render(
                plist_data,
                bundle_id=str(kwargs.get("bundle_id", "tech.route.macos.angelos")),
                cert_sha1=str(kwargs.get("cert_sha1", cert_sha1)),
                template_text=str(kwargs.get("template_text", template_text)),
                expected_team_id=kwargs.get("expected_team_id"),  # type: ignore[arg-type]
                now=now,
            )
        except ValueError as err:
            assert expected_substr in str(err), f"{label}: expected {expected_substr!r} in {err}"
            passed += 1
            return
        raise AssertionError(f"{label}: expected ValueError containing {expected_substr!r}")

    # 4. Wrong bundle ID.
    expect_fail(
        "wrong bundle id",
        make_profile(
            Entitlements={
                "com.apple.application-identifier": "AS64UWLBLD.com.example.other",
                "com.apple.developer.team-identifier": "AS64UWLBLD",
                "keychain-access-groups": ["AS64UWLBLD.*"],
            }
        ),
        "does not match expected",
    )

    # 5. Wildcard App ID rejected.
    expect_fail(
        "wildcard app id",
        make_profile(
            Entitlements={
                "com.apple.application-identifier": "AS64UWLBLD.*",
                "com.apple.developer.team-identifier": "AS64UWLBLD",
                "keychain-access-groups": ["AS64UWLBLD.*"],
            }
        ),
        "wildcard",
    )

    # 6. Missing com.apple.application-identifier (and iOS application-identifier) rejected.
    expect_fail(
        "missing app id",
        make_profile(
            Entitlements={
                "com.apple.developer.team-identifier": "AS64UWLBLD",
                "keychain-access-groups": ["AS64UWLBLD.*"],
            }
        ),
        "missing 'com.apple.application-identifier'",
    )
    expect_fail(
        "ios app id",
        make_profile(
            Entitlements={
                "application-identifier": "AS64UWLBLD.tech.route.macos.angelos",
                "com.apple.developer.team-identifier": "AS64UWLBLD",
                "keychain-access-groups": ["AS64UWLBLD.*"],
            }
        ),
        "iOS 'application-identifier'",
    )

    # 7. Wrong TEAM_ID.
    expect_fail(
        "wrong team id",
        make_profile(),
        "does not match TEAM_ID",
        expected_team_id="ZZZZZZZZZZ",
    )

    # 8. Missing or mismatched com.apple.developer.team-identifier in Entitlements.
    expect_fail(
        "missing ent team id",
        make_profile(
            Entitlements={
                "com.apple.application-identifier": "AS64UWLBLD.tech.route.macos.angelos",
                "keychain-access-groups": ["AS64UWLBLD.*"],
            }
        ),
        "com.apple.developer.team-identifier",
    )
    expect_fail(
        "mismatched ent team id",
        make_profile(
            Entitlements={
                "com.apple.application-identifier": "AS64UWLBLD.tech.route.macos.angelos",
                "com.apple.developer.team-identifier": "ZZZZZZZZZZ",
                "keychain-access-groups": ["AS64UWLBLD.*"],
            }
        ),
        "does not match team",
    )

    # 9. Missing, empty, disallowed, or overly broad keychain-access-groups rejected.
    expect_fail(
        "missing keychain groups",
        make_profile(
            Entitlements={
                "com.apple.application-identifier": "AS64UWLBLD.tech.route.macos.angelos",
                "com.apple.developer.team-identifier": "AS64UWLBLD",
            }
        ),
        "keychain-access-groups",
    )
    expect_fail(
        "empty keychain groups",
        make_profile(
            Entitlements={
                "com.apple.application-identifier": "AS64UWLBLD.tech.route.macos.angelos",
                "com.apple.developer.team-identifier": "AS64UWLBLD",
                "keychain-access-groups": [],
            }
        ),
        "keychain-access-groups",
    )
    expect_fail(
        "disallowed keychain group",
        make_profile(
            Entitlements={
                "com.apple.application-identifier": "AS64UWLBLD.tech.route.macos.angelos",
                "com.apple.developer.team-identifier": "AS64UWLBLD",
                "keychain-access-groups": ["AS64UWLBLD.other.app"],
            }
        ),
        "does not permit",
    )
    expect_fail(
        "bare wildcard keychain group",
        make_profile(
            Entitlements={
                "com.apple.application-identifier": "AS64UWLBLD.tech.route.macos.angelos",
                "com.apple.developer.team-identifier": "AS64UWLBLD",
                "keychain-access-groups": ["*"],
            }
        ),
        "does not permit",
    )

    # 10. Expired profile rejected.
    expect_fail(
        "expired profile",
        make_profile(ExpirationDate=past),
        "expired",
    )

    # 11. Signing cert not included rejected.
    expect_fail(
        "missing cert",
        make_profile(),
        "not included in provisioning profile",
        cert_sha1=other_sha1,
    )

    # 12. Non-OSX / missing / empty Platform rejected.
    expect_fail(
        "ios platform",
        make_profile(Platform=["iOS"]),
        "Platform containing 'OSX'",
    )
    expect_fail(
        "missing platform",
        make_profile(Platform=_DELETE),
        "Platform containing 'OSX'",
    )
    expect_fail(
        "empty platform",
        make_profile(Platform=[]),
        "Platform containing 'OSX'",
    )

    # 13. Missing/false ProvisionsAllDevices and ProvisionedDevices (dev profile) rejected.
    expect_fail(
        "missing ProvisionsAllDevices",
        make_profile(ProvisionsAllDevices=_DELETE),
        "ProvisionsAllDevices = true",
    )
    expect_fail(
        "false ProvisionsAllDevices",
        make_profile(ProvisionsAllDevices=False),
        "ProvisionsAllDevices = true",
    )
    expect_fail(
        "development profile with ProvisionedDevices",
        make_profile(ProvisionedDevices=["00008112-0011223344556677"]),
        "ProvisionedDevices",
    )

    # 14. Refuses to emit any entitlement not allowed by the profile or narrow Hardened Runtime
    # allowlist (including non-true values for camera and other Hardened Runtime entitlements).
    extra_template = template_text.replace(
        "</dict>",
        "    <key>com.apple.developer.associated-domains</key>\n"
        "    <array><string>applinks:example.com</string></array>\n"
        "</dict>",
    )
    expect_fail(
        "disallowed template entitlement",
        make_profile(),
        "is not allowed by provisioning profile Entitlements",
        template_text=extra_template,
    )
    for label, bad_snippet in [
        (
            "hardened-runtime audio-input rejected",
            "    <key>com.apple.security.device.audio-input</key>\n    <true/>\n",
        ),
        (
            "hardened-runtime allow-jit rejected",
            "    <key>com.apple.security.cs.allow-jit</key>\n    <true/>\n",
        ),
        (
            "hardened-runtime disable-library-validation rejected",
            "    <key>com.apple.security.cs.disable-library-validation</key>\n    <true/>\n",
        ),
    ]:
        expect_fail(
            label,
            make_profile(),
            "is not allowed by provisioning profile Entitlements",
            template_text=template_text.replace("</dict>", bad_snippet + "</dict>"),
        )
    for label, bad_camera_value in [
        ("camera false rejected", "<false/>"),
        ("camera int 1 rejected", "<integer>1</integer>"),
        ("camera string rejected", "<string>true</string>"),
    ]:
        mutated = template_text.replace(
            "<key>com.apple.security.device.camera</key>\n    <true/>",
            f"<key>com.apple.security.device.camera</key>\n    {bad_camera_value}",
        )
        assert mutated != template_text, "expected camera entitlement in template"
        expect_fail(
            label,
            make_profile(),
            "is not allowed by provisioning profile Entitlements",
            template_text=mutated,
        )

    # 15. Profile that explicitly includes com.apple.security.device.camera = true also passes.
    team_explicit_cam, rendered_explicit_cam = verify_and_render(
        make_profile(
            Entitlements={
                "com.apple.application-identifier": "AS64UWLBLD.tech.route.macos.angelos",
                "com.apple.developer.team-identifier": "AS64UWLBLD",
                "com.apple.security.device.camera": True,
                "keychain-access-groups": ["AS64UWLBLD.*"],
            }
        ),
        bundle_id="tech.route.macos.angelos",
        cert_sha1=cert_sha1,
        template_text=template_text,
        now=now,
    )
    assert team_explicit_cam == "AS64UWLBLD"
    assert plistlib.loads(rendered_explicit_cam.encode("utf-8"))[
        "com.apple.security.device.camera"
    ] is True
    passed += 1

    # 16. End-to-end temp file write check.
    with tempfile.TemporaryDirectory() as tmp:
        plist_file = Path(tmp) / "profile.plist"
        out_file = Path(tmp) / "Angelos.entitlements"
        plist_file.write_bytes(make_profile())
        _, written = verify_and_render(
            plist_file.read_bytes(),
            bundle_id="tech.route.macos.angelos",
            cert_sha1=cert_sha1,
            template_text=template_text,
            now=now,
        )
        out_file.write_text(written, encoding="utf-8")
        out_parsed = plistlib.loads(out_file.read_bytes())
        assert out_parsed["keychain-access-groups"] == [
            "AS64UWLBLD.tech.route.macos.angelos"
        ]
        assert out_parsed["com.apple.security.device.camera"] is True
    passed += 1

    print(f"verify-provisioning-profile.py self-test: {passed}/{passed} cases passed.")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="Run built-in validation tests")
    parser.add_argument("--plist", type=Path, help="Decoded provisioning profile XML plist path")
    parser.add_argument("--bundle-id", help="Expected CFBundleIdentifier")
    parser.add_argument("--cert-sha1", help="40-hex SHA-1 of the signing certificate")
    parser.add_argument("--team-id", default=None, help="Optional expected Apple Team ID")
    parser.add_argument("--template", type=Path, help="Entitlements template (.in) path")
    parser.add_argument("--out-entitlements", type=Path, help="Output path for generated entitlements")
    args = parser.parse_args()

    if args.self_test:
        run_self_test()
        return

    missing = [
        name
        for name, val in (
            ("--plist", args.plist),
            ("--bundle-id", args.bundle_id),
            ("--cert-sha1", args.cert_sha1),
            ("--template", args.template),
            ("--out-entitlements", args.out_entitlements),
        )
        if not val
    ]
    if missing:
        raise SystemExit(f"error: missing required argument(s): {', '.join(missing)}")

    try:
        team_id, rendered = verify_and_render(
            plist_bytes=args.plist.read_bytes(),
            bundle_id=args.bundle_id,
            cert_sha1=args.cert_sha1,
            template_text=args.template.read_text(encoding="utf-8"),
            expected_team_id=args.team_id or None,
        )
    except ValueError as exc:
        raise SystemExit(f"error: {exc}") from exc

    args.out_entitlements.write_text(rendered, encoding="utf-8")
    print(team_id)


if __name__ == "__main__":
    main()
