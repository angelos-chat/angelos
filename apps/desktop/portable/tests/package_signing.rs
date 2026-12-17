//! Regression tests for `apps/desktop/package-angelos.sh` signing identity resolution.
//!
//! Runs a copied `package-angelos.sh --without-p2p` inside a disposable temp workspace with mocked
//! `security`, `cargo`, `plutil`, and `codesign` shims — zero macOS Keychain, network, or repo
//! writes. Models Apple's two-section `security find-identity -p codesigning` output ("Matching
//! identities" + "Valid identities only") alongside `-v` valid-only output.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const LOCAL_SHA1: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const LOCAL_SHA2: &str = "DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD";
const DEV_SHA1: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
const DEV_SHA2: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC";

struct Fixture {
    root: PathBuf,
    script: PathBuf,
    bindir: PathBuf,
    sign_log: PathBuf,
    dummy_profile: PathBuf,
}

impl Fixture {
    fn new(security_script: &str) -> Self {
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "angelos-package-signing-test-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let app = root.join("apps/desktop");
        let bindir = root.join("bin");
        let tmpdir = root.join("tmp");
        for dir in [
            app.join("Support"),
            app.join("assets/icons"),
            app.join("target/release"),
            bindir.clone(),
            tmpdir,
        ] {
            fs::create_dir_all(dir).unwrap();
        }

        let desktop_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        fs::copy(
            desktop_src.join("package-angelos.sh"),
            app.join("package-angelos.sh"),
        )
        .unwrap();
        fs::copy(
            desktop_src.join("Support/Info.plist"),
            app.join("Support/Info.plist"),
        )
        .unwrap();
        fs::copy(
            desktop_src.join("Support/Angelos-local.entitlements"),
            app.join("Support/Angelos-local.entitlements"),
        )
        .unwrap();
        for rel in [
            "Support/Hermes.icns",
            "Support/THIRD_PARTY_NOTICES.txt",
            "assets/icons/LICENSE",
            "target/release/hermes-desktop",
        ] {
            fs::write(app.join(rel), b"synthetic fixture\n").unwrap();
        }
        let dummy_profile = root.join("Angelos.provisionprofile");
        fs::write(&dummy_profile, b"synthetic profile\n").unwrap();

        let sign_log = root.join("codesign.log");
        write_exec(&bindir.join("security"), security_script);
        write_exec(&bindir.join("cargo"), "#!/bin/sh\nexit 0\n");
        write_exec(&bindir.join("plutil"), "#!/bin/sh\nexit 0\n");
        write_exec(
            &bindir.join("codesign"),
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$TEST_SIGN_LOG\"\n",
        );

        Self {
            script: app.join("package-angelos.sh"),
            root,
            bindir,
            sign_log,
            dummy_profile,
        }
    }

    fn run(&self, extra_env: &[(&str, &str)]) -> Output {
        let _ = fs::remove_file(&self.sign_log);
        let mut cmd = Command::new("/bin/sh");
        cmd.arg(&self.script)
            .arg("--without-p2p")
            .current_dir(&self.root)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.bindir.display()))
            .env("TMPDIR", self.root.join("tmp"))
            .env("TEST_SIGN_LOG", &self.sign_log);
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }

    fn sign_calls(&self) -> String {
        fs::read_to_string(&self.sign_log).unwrap_or_default()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn write_exec(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

#[test]
fn trusted_canivete_dev_is_deduplicated_across_two_section_security_output() {
    // Apple's `security find-identity -p codesigning` (without -v) prints both
    // "Matching identities" and "Valid identities only", listing a single trusted cert twice
    // with the identical SHA-1. Automatic local signing and explicit SIGN_IDENTITY must both
    // succeed and sign by the unique 40-hex SHA-1.
    let security = format!(
        r#"#!/bin/sh
case " $* " in
  *' -v '*)
    printf '  1) {LOCAL_SHA1} "Canivete Dev"\n     1 valid identities found\n'
    ;;
  *)
    printf 'Policy: Code Signing\n  Matching identities\n  1) {LOCAL_SHA1} "Canivete Dev"\n     1 identities found\n\n  Valid identities only\n  1) {LOCAL_SHA1} "Canivete Dev"\n     1 valid identities found\n'
    ;;
esac
"#
    );
    let fx = Fixture::new(&security);

    let auto = fx.run(&[]);
    assert!(
        auto.status.success(),
        "auto local signing with single trusted Canivete Dev must succeed; stderr={}",
        String::from_utf8_lossy(&auto.stderr)
    );
    assert!(
        String::from_utf8_lossy(&auto.stdout).contains("(Canivete Dev, unprovisioned local/dev build)")
    );
    assert!(fx.sign_calls().contains(&format!("--sign {LOCAL_SHA1}")));
    assert!(
        fx.sign_calls()
            .contains("--entitlements")
            && fx.sign_calls().contains("Support/Angelos-local.entitlements"),
        "local build must sign with Support/Angelos-local.entitlements; calls={}",
        fx.sign_calls()
    );

    let explicit = fx.run(&[("SIGN_IDENTITY", "Canivete Dev")]);
    assert!(
        explicit.status.success(),
        "explicit SIGN_IDENTITY='Canivete Dev' (trusted) must succeed; stderr={}",
        String::from_utf8_lossy(&explicit.stderr)
    );
    assert!(fx.sign_calls().contains(&format!("--sign {LOCAL_SHA1}")));
    assert!(
        fx.sign_calls()
            .contains("--entitlements")
            && fx.sign_calls().contains("Support/Angelos-local.entitlements"),
        "local build must sign with Support/Angelos-local.entitlements; calls={}",
        fx.sign_calls()
    );

    // Provisioning profile must still be rejected for non-Developer-ID local certs.
    let with_profile = fx.run(&[
        ("SIGN_IDENTITY", "Canivete Dev"),
        ("PROVISIONING_PROFILE", fx.dummy_profile.to_str().unwrap()),
    ]);
    assert!(!with_profile.status.success());
    assert!(
        String::from_utf8_lossy(&with_profile.stderr)
            .contains("PROVISIONING_PROFILE requires a Developer ID Application signing identity")
    );
}

#[test]
fn untrusted_self_signed_canivete_dev_works_for_auto_and_explicit_sign_identity() {
    // An untrusted self-signed local cert appears in "Matching identities" with a CSSMERR suffix
    // and NOT in "Valid identities only" (nor in `-v`). Both auto fallback and explicit
    // SIGN_IDENTITY (by name or lowercase SHA-1) must accept it as an unprovisioned local cert.
    let security = format!(
        r#"#!/bin/sh
case " $* " in
  *' -v '*)
    printf '     0 valid identities found\n'
    ;;
  *)
    printf 'Policy: Code Signing\n  Matching identities\n  1) {LOCAL_SHA1} "Canivete Dev" (CSSMERR_TP_NOT_TRUSTED)\n     1 identities found\n\n  Valid identities only\n     0 valid identities found\n'
    ;;
esac
"#
    );
    let fx = Fixture::new(&security);

    let auto = fx.run(&[]);
    assert!(
        auto.status.success(),
        "auto local signing with single untrusted Canivete Dev must succeed; stderr={}",
        String::from_utf8_lossy(&auto.stderr)
    );
    assert!(fx.sign_calls().contains(&format!("--sign {LOCAL_SHA1}")));
    assert!(
        fx.sign_calls()
            .contains("--entitlements")
            && fx.sign_calls().contains("Support/Angelos-local.entitlements"),
        "local build must sign with Support/Angelos-local.entitlements; calls={}",
        fx.sign_calls()
    );

    let explicit_name = fx.run(&[("SIGN_IDENTITY", "Canivete Dev")]);
    assert!(
        explicit_name.status.success(),
        "explicit SIGN_IDENTITY='Canivete Dev' (untrusted) must succeed; stderr={}",
        String::from_utf8_lossy(&explicit_name.stderr)
    );
    assert!(
        String::from_utf8_lossy(&explicit_name.stdout)
            .contains("(Canivete Dev, unprovisioned local/dev build)")
    );
    assert!(fx.sign_calls().contains(&format!("--sign {LOCAL_SHA1}")));
    assert!(
        fx.sign_calls()
            .contains("--entitlements")
            && fx.sign_calls().contains("Support/Angelos-local.entitlements"),
        "local build must sign with Support/Angelos-local.entitlements; calls={}",
        fx.sign_calls()
    );

    let lower_sha = LOCAL_SHA1.to_ascii_lowercase();
    let explicit_sha = fx.run(&[("SIGN_IDENTITY", &lower_sha)]);
    assert!(
        explicit_sha.status.success(),
        "explicit lowercase SHA-1 of untrusted Canivete Dev must succeed; stderr={}",
        String::from_utf8_lossy(&explicit_sha.stderr)
    );
    assert!(fx.sign_calls().contains(&format!("--sign {LOCAL_SHA1}")));
    assert!(
        fx.sign_calls()
            .contains("--entitlements")
            && fx.sign_calls().contains("Support/Angelos-local.entitlements"),
        "local build must sign with Support/Angelos-local.entitlements; calls={}",
        fx.sign_calls()
    );
}

#[test]
fn distinct_ambiguous_local_certs_are_still_rejected_and_missing_falls_back_to_adhoc() {
    // Two distinct SHA-1s for "Canivete Dev" must still fail as ambiguous.
    let security_dup = format!(
        r#"#!/bin/sh
case " $* " in
  *' -v '*)
    printf '     0 valid identities found\n'
    ;;
  *)
    printf 'Policy: Code Signing\n  Matching identities\n  1) {LOCAL_SHA1} "Canivete Dev" (CSSMERR_TP_NOT_TRUSTED)\n  2) {LOCAL_SHA2} "Canivete Dev" (CSSMERR_TP_NOT_TRUSTED)\n     2 identities found\n\n  Valid identities only\n     0 valid identities found\n'
    ;;
esac
"#
    );
    let fx_dup = Fixture::new(&security_dup);
    let auto_dup = fx_dup.run(&[]);
    assert!(!auto_dup.status.success());
    assert!(
        String::from_utf8_lossy(&auto_dup.stderr)
            .contains("multiple codesigning certificates match \"Canivete Dev\"")
    );

    let explicit_dup = fx_dup.run(&[("SIGN_IDENTITY", "Canivete Dev")]);
    assert!(!explicit_dup.status.success());
    assert!(
        String::from_utf8_lossy(&explicit_dup.stderr).contains("matches 2 codesigning identities")
    );

    // Zero identities: auto falls back to ad hoc; explicit missing fails.
    let security_empty = "#!/bin/sh\nprintf '     0 valid identities found\\n'\n";
    let fx_empty = Fixture::new(security_empty);
    let auto_adhoc = fx_empty.run(&[]);
    assert!(auto_adhoc.status.success());
    assert!(
        String::from_utf8_lossy(&auto_adhoc.stdout)
            .contains("(ad hoc, unprovisioned local/dev build)")
    );
    assert!(fx_empty.sign_calls().contains("--sign -"));
    assert!(
        fx_empty
            .sign_calls()
            .contains("Support/Angelos-local.entitlements"),
        "ad-hoc build must sign with Support/Angelos-local.entitlements; calls={}",
        fx_empty.sign_calls()
    );

    let missing = fx_empty.run(&[("SIGN_IDENTITY", "missing")]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("did not match any codesigning identity"));
}

#[test]
fn developer_id_enforces_valid_cert_ambiguity_rejection_and_mandatory_profile() {
    // Valid Developer ID cert: partial name and lowercase SHA-1 must classify as Developer ID and
    // require PROVISIONING_PROFILE.
    let security_valid = format!(
        r#"#!/bin/sh
printf '  1) {DEV_SHA1} "Developer ID Application: Example (AS64UWLBLD)"\n     1 valid identities found\n'
"#
    );
    let fx_valid = Fixture::new(&security_valid);
    for id in ["Developer ID Application", &DEV_SHA1.to_ascii_lowercase()] {
        let out = fx_valid.run(&[("SIGN_IDENTITY", id)]);
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr)
                .contains("Developer ID signing requires PROVISIONING_PROFILE"),
            "id={id}: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Explicit ad hoc still succeeds without profile.
    let adhoc = fx_valid.run(&[("SIGN_IDENTITY", "-")]);
    assert!(adhoc.status.success());
    assert!(fx_valid.sign_calls().contains("--sign -"));

    // Invalid/expired Developer ID cert (absent from `-v`, present only in non-`-v`) must NEVER
    // be downgraded to a local cert or accepted for signing.
    let security_expired_dev = format!(
        r#"#!/bin/sh
case " $* " in
  *' -v '*)
    printf '     0 valid identities found\n'
    ;;
  *)
    printf 'Policy: Code Signing\n  Matching identities\n  1) {DEV_SHA1} "Developer ID Application: Example (AS64UWLBLD)" (CSSMERR_TP_CERT_EXPIRED)\n     1 identities found\n\n  Valid identities only\n     0 valid identities found\n'
    ;;
esac
"#
    );
    let fx_expired = Fixture::new(&security_expired_dev);
    let expired_res = fx_expired.run(&[("SIGN_IDENTITY", "Developer ID Application")]);
    assert!(!expired_res.status.success());
    assert!(
        String::from_utf8_lossy(&expired_res.stderr)
            .contains("invalid/untrusted Developer ID Application certificate")
    );

    // Two distinct valid Developer ID certs must be rejected as ambiguous.
    let security_ambig = format!(
        r#"#!/bin/sh
printf '  1) {DEV_SHA1} "Developer ID Application: Example (AS64UWLBLD)"\n  2) {DEV_SHA2} "Developer ID Application: Example (AS64UWLBLD)"\n     2 valid identities found\n'
"#
    );
    let fx_ambig = Fixture::new(&security_ambig);
    let ambig = fx_ambig.run(&[("SIGN_IDENTITY", "Developer ID Application")]);
    assert!(!ambig.status.success());
    assert!(String::from_utf8_lossy(&ambig.stderr).contains("matches 2 codesigning identities"));
}

#[test]
fn local_entitlements_allow_camera_only_without_keychain_access_groups() {
    let desktop_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let local = fs::read_to_string(desktop_src.join("Support/Angelos-local.entitlements"))
        .expect("Angelos-local.entitlements must exist");
    let mut keys = Vec::new();
    let mut rest = local.as_str();
    while let Some(start) = rest.find("<key>") {
        let after = &rest[start + 5..];
        let end = after.find("</key>").expect("unterminated <key> in plist");
        keys.push(after[..end].trim().to_owned());
        rest = &after[end + 6..];
    }
    assert_eq!(
        keys,
        vec!["com.apple.security.device.camera"],
        "Angelos-local.entitlements must declare ONLY com.apple.security.device.camera"
    );
    assert!(
        local.contains("<true/>") && !local.contains("<false/>"),
        "Angelos-local.entitlements must set camera entitlement to <true/>: {local}"
    );
}
