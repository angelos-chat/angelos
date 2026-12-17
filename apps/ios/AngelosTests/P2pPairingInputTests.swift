import Foundation
import XCTest
@testable import HermesCore

/// Runs the canonical `p2p-pairing-link-vectors.json` golden vectors through the real UniFFI
/// `parseP2pPairingInput(_at)` and `parseP2pPairLink(_at)` bindings.
final class P2pPairingInputTests: XCTestCase {
    private static let expectedVectorsSha256 =
        "9871d43d643f0f2b8b034c636d994df6dec82f2cbc751abc71d83adad029ad39"
    private static let fixedNowSecs: UInt64 = 1_800_000_000
    private static let maxInputBytes = 16_384

    private struct VectorDocument: Decodable {
        let version: Int
        let valid: [ValidVector]
        let invalid: [InvalidVector]
    }

    private struct ValidVector: Decodable {
        let name: String
        let input: String
        let canonicalCode: String
        let fromLink: Bool
        let linkOnlyError: String?

        enum CodingKeys: String, CodingKey {
            case name, input
            case canonicalCode = "canonical_code"
            case fromLink = "from_link"
            case linkOnlyError = "link_only_error"
        }
    }

    private struct InvalidVector: Decodable {
        let name: String
        let input: String
        let error: String
        let linkOnlyError: String?

        enum CodingKeys: String, CodingKey {
            case name, input, error
            case linkOnlyError = "link_only_error"
        }
    }

    private struct EnvResolutionError: Error, CustomStringConvertible {
        let description: String
    }

    private static func isRegularFile(_ path: String) -> Bool {
        var isDir: ObjCBool = false
        return FileManager.default.fileExists(atPath: path, isDirectory: &isDir) && !isDir.boolValue
    }

    /// Strict explicit-env resolution: if `HERMES_PAIRING_LINK_VECTORS` or `HERMES_NATIVE_REPO` is
    /// present in `environment` (even empty or whitespace-only), it MUST resolve to an existing
    /// regular file and NEVER falls back to later env vars or default fixture paths.
    private static func resolveVectorsFile(
        environment: [String: String],
        fallbackCandidates: [URL],
        isRegularFile checkRegularFile: (String) -> Bool = isRegularFile
    ) throws -> URL {
        if let rawExplicit = environment["HERMES_PAIRING_LINK_VECTORS"] {
            let trimmed = rawExplicit.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else {
                throw EnvResolutionError(
                    description: "HERMES_PAIRING_LINK_VECTORS is set but empty/whitespace-only (unset it to use default fixture lookup)"
                )
            }
            let url = URL(fileURLWithPath: trimmed)
            guard checkRegularFile(url.path) else {
                throw EnvResolutionError(
                    description: "HERMES_PAIRING_LINK_VECTORS is set (\(trimmed)) but does not exist or is not a regular file"
                )
            }
            return url
        }

        if let rawRepo = environment["HERMES_NATIVE_REPO"] {
            let trimmed = rawRepo.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else {
                throw EnvResolutionError(
                    description: "HERMES_NATIVE_REPO is set but empty/whitespace-only (unset it to use default fixture lookup)"
                )
            }
            let url = URL(fileURLWithPath: trimmed)
                .appendingPathComponent("core/tests/fixtures/p2p-pairing-link-vectors.json")
            guard checkRegularFile(url.path) else {
                throw EnvResolutionError(
                    description: "HERMES_NATIVE_REPO is set (\(trimmed)) but \(url.path) does not exist or is not a regular file"
                )
            }
            return url
        }

        for url in fallbackCandidates where checkRegularFile(url.path) {
            return url
        }

        let searched = fallbackCandidates.map(\.path).joined(separator: ", ")
        throw EnvResolutionError(
            description: "Could not locate p2p-pairing-link-vectors.json; searched: \(searched)"
        )
    }

    private func defaultFallbackCandidates(environment: [String: String]) -> [URL] {
        let fm = FileManager.default
        var candidates: [URL] = []

        let thisFile = URL(fileURLWithPath: #filePath)
        // Linux harness (`scripts/test-swift-linux.sh`): `<harness>/Tests/AngelosTests/<file>.swift` -> `<harness>/Fixtures/`
        let harnessRoot = thisFile
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
        candidates.append(harnessRoot.appendingPathComponent("Fixtures/p2p-pairing-link-vectors.json"))

        // Harness cwd (`Fixtures/p2p-pairing-link-vectors.json`)
        let cwd = URL(fileURLWithPath: fm.currentDirectoryPath)
        candidates.append(cwd.appendingPathComponent("Fixtures/p2p-pairing-link-vectors.json"))

        // Direct repo / Xcode checkout: `<repo>/apps/ios/AngelosTests/<file>.swift` -> `<repo>/core/tests/fixtures/`
        let repoRoot = harnessRoot.deletingLastPathComponent()
        candidates.append(repoRoot.appendingPathComponent("core/tests/fixtures/p2p-pairing-link-vectors.json"))

        // Host nodocker harness invoked from repo root (`OLDPWD` points to repo root)
        if let oldPwd = environment["OLDPWD"], !oldPwd.isEmpty {
            candidates.append(
                URL(fileURLWithPath: oldPwd)
                    .appendingPathComponent("core/tests/fixtures/p2p-pairing-link-vectors.json")
            )
        }
        candidates.append(cwd.appendingPathComponent("core/tests/fixtures/p2p-pairing-link-vectors.json"))
        return candidates
    }

    /// Pure-Swift FIPS 180-4 SHA-256 (works identically on Linux Swift without CryptoKit and Apple platforms).
    private static func sha256Hex(_ data: Data) -> String {
        let k: [UInt32] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
            0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
            0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
            0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
            0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
            0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
            0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
        ]
        @inline(__always) func rotr(_ x: UInt32, _ n: UInt32) -> UInt32 {
            (x >> n) | (x << (32 - n))
        }

        var msg = [UInt8](data)
        let bitLen = UInt64(msg.count) &* 8
        msg.append(0x80)
        while (msg.count % 64) != 56 {
            msg.append(0x00)
        }
        for shift in stride(from: 56, through: 0, by: -8) {
            msg.append(UInt8((bitLen >> UInt64(shift)) & 0xff))
        }

        var h0: UInt32 = 0x6a09e667
        var h1: UInt32 = 0xbb67ae85
        var h2: UInt32 = 0x3c6ef372
        var h3: UInt32 = 0xa54ff53a
        var h4: UInt32 = 0x510e527f
        var h5: UInt32 = 0x9b05688c
        var h6: UInt32 = 0x1f83d9ab
        var h7: UInt32 = 0x5be0cd19

        var w = [UInt32](repeating: 0, count: 64)
        for chunkStart in stride(from: 0, to: msg.count, by: 64) {
            for i in 0..<16 {
                let j = chunkStart + i * 4
                w[i] = (UInt32(msg[j]) << 24)
                    | (UInt32(msg[j + 1]) << 16)
                    | (UInt32(msg[j + 2]) << 8)
                    | UInt32(msg[j + 3])
            }
            for i in 16..<64 {
                let s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3)
                let s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10)
                w[i] = w[i - 16] &+ s0 &+ w[i - 7] &+ s1
            }

            var a = h0, b = h1, c = h2, d = h3
            var e = h4, f = h5, g = h6, h = h7
            for i in 0..<64 {
                let s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)
                let ch = (e & f) ^ ((~e) & g)
                let temp1 = h &+ s1 &+ ch &+ k[i] &+ w[i]
                let s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)
                let maj = (a & b) ^ (a & c) ^ (b & c)
                let temp2 = s0 &+ maj

                h = g
                g = f
                f = e
                e = d &+ temp1
                d = c
                c = b
                b = a
                a = temp1 &+ temp2
            }

            h0 = h0 &+ a
            h1 = h1 &+ b
            h2 = h2 &+ c
            h3 = h3 &+ d
            h4 = h4 &+ e
            h5 = h5 &+ f
            h6 = h6 &+ g
            h7 = h7 &+ h
        }

        return [h0, h1, h2, h3, h4, h5, h6, h7]
            .map { String(format: "%08x", $0) }
            .joined()
    }

    private func inviteKindString(_ kind: P2pInviteErrorKind) -> String {
        switch kind {
        case .tooLong: "too_long"
        case .badPrefix: "bad_prefix"
        case .badFormat: "bad_format"
        case .badChecksum: "bad_checksum"
        case .badEncoding: "bad_encoding"
        case .badJson: "bad_json"
        case .duplicateKey: "duplicate_key"
        case .unsupportedVersion: "unsupported_version"
        case .badField: "bad_field"
        }
    }

    private func errorCodeString(_ error: P2pPairingInputError) -> String {
        switch error {
        case .NotHermes: "not_hermes"
        case .MalformedLink: "malformed_link"
        case .UnsupportedLink: "unsupported_link"
        case .TooLong: "too_long"
        case .Invite(let kind, _): "invite:\(inviteKindString(kind))"
        }
    }

    private func trimOuterAsciiWhitespace(_ text: String) -> String {
        let bytes = Array(text.utf8)
        func isAsciiWs(_ b: UInt8) -> Bool {
            b == 0x20 || b == 0x09 || b == 0x0A || b == 0x0B || b == 0x0C || b == 0x0D
        }
        var start = 0
        var end = bytes.count
        while start < end && isAsciiWs(bytes[start]) { start += 1 }
        while end > start && isAsciiWs(bytes[end - 1]) { end -= 1 }
        return String(decoding: bytes[start..<end], as: UTF8.self)
    }

    private func invitePayloadBody(_ canonicalCode: String) -> String {
        let prefix = "hermes-p2p-v1:"
        guard canonicalCode.hasPrefix(prefix), let dot = canonicalCode.lastIndex(of: ".") else {
            return canonicalCode
        }
        return String(canonicalCode[canonicalCode.index(canonicalCode.startIndex, offsetBy: prefix.count)..<dot])
    }

    func testResolveVectorsFileEnforcesStrictExplicitEnvRules() throws {
        // Sanity-check SHA-256 helper against FIPS 180-4 vectors.
        XCTAssertEqual(
            Self.sha256Hex(Data()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        )
        XCTAssertEqual(
            Self.sha256Hex(Data("abc".utf8)),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        )

        let scratch = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-pairing-vec-env-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: scratch, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: scratch) }

        let fallback = scratch.appendingPathComponent("fallback.json")
        try Data("{}".utf8).write(to: fallback)

        let explicitFile = scratch.appendingPathComponent("explicit.json")
        try Data("{}".utf8).write(to: explicitFile)

        let repoDir = scratch.appendingPathComponent("repo")
        let repoFixture = repoDir.appendingPathComponent("core/tests/fixtures/p2p-pairing-link-vectors.json")
        try FileManager.default.createDirectory(
            at: repoFixture.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        try Data("{}".utf8).write(to: repoFixture)

        // Absent explicit env vars -> uses fallback.
        let resolvedFallback = try Self.resolveVectorsFile(
            environment: [:],
            fallbackCandidates: [fallback]
        )
        XCTAssertEqual(resolvedFallback.path, fallback.path)

        // Explicit HERMES_PAIRING_LINK_VECTORS empty, whitespace, missing, or directory -> fails (never falls back).
        for bad in ["", "  \t\n ", scratch.appendingPathComponent("missing.json").path, scratch.path] {
            XCTAssertThrowsError(
                try Self.resolveVectorsFile(
                    environment: [
                        "HERMES_PAIRING_LINK_VECTORS": bad,
                        "HERMES_NATIVE_REPO": repoDir.path,
                    ],
                    fallbackCandidates: [fallback]
                ),
                "Expected strict failure for HERMES_PAIRING_LINK_VECTORS=\(bad.debugDescription)"
            )
        }

        // Explicit HERMES_NATIVE_REPO empty, whitespace, or missing fixture -> fails (never falls back).
        for bad in ["", "   ", scratch.appendingPathComponent("missing-repo").path, scratch.path] {
            XCTAssertThrowsError(
                try Self.resolveVectorsFile(
                    environment: ["HERMES_NATIVE_REPO": bad],
                    fallbackCandidates: [fallback]
                ),
                "Expected strict failure for HERMES_NATIVE_REPO=\(bad.debugDescription)"
            )
        }

        // Valid HERMES_PAIRING_LINK_VECTORS wins over HERMES_NATIVE_REPO and fallback.
        let resolvedExplicit = try Self.resolveVectorsFile(
            environment: [
                "HERMES_PAIRING_LINK_VECTORS": explicitFile.path,
                "HERMES_NATIVE_REPO": repoDir.path,
            ],
            fallbackCandidates: [fallback]
        )
        XCTAssertEqual(resolvedExplicit.path, explicitFile.path)

        // Valid HERMES_NATIVE_REPO resolves its fixture path.
        let resolvedRepo = try Self.resolveVectorsFile(
            environment: ["HERMES_NATIVE_REPO": repoDir.path],
            fallbackCandidates: [fallback]
        )
        XCTAssertEqual(resolvedRepo.path, repoFixture.path)
    }

    func testPairingLinkGoldenVectorsThroughGeneratedBindings() throws {
        let env = ProcessInfo.processInfo.environment
        let url = try Self.resolveVectorsFile(
            environment: env,
            fallbackCandidates: defaultFallbackCandidates(environment: env)
        )
        let data = try Data(contentsOf: url)
        XCTAssertEqual(
            Self.sha256Hex(data),
            Self.expectedVectorsSha256,
            "p2p-pairing-link-vectors.json sha256 drifted at \(url.path)"
        )

        let doc = try JSONDecoder().decode(VectorDocument.self, from: data)
        XCTAssertEqual(doc.version, 1)
        XCTAssertFalse(doc.valid.isEmpty, "valid vectors must not be empty")
        XCTAssertFalse(doc.invalid.isEmpty, "invalid vectors must not be empty")

        var seenNames = Set<String>()
        for name in doc.valid.map(\.name) + doc.invalid.map(\.name) {
            XCTAssertFalse(name.isEmpty)
            XCTAssertTrue(seenNames.insert(name).inserted, "duplicate vector name: \(name)")
        }

        // Valid vectors
        for vec in doc.valid {
            let parsed = try parseP2pPairingInputAt(input: vec.input, nowUnixSecs: Self.fixedNowSecs)
            XCTAssertEqual(parsed.secret.reveal(), vec.canonicalCode, "\(vec.name): secret.reveal()")
            XCTAssertEqual(parsed.fromLink, vec.fromLink, "\(vec.name): fromLink")

            let wall = try parseP2pPairingInput(input: vec.input)
            XCTAssertEqual(wall.secret.reveal(), vec.canonicalCode, "\(vec.name): wall secret.reveal()")
            XCTAssertEqual(wall.fromLink, vec.fromLink, "\(vec.name): wall fromLink")

            let rawPreview = try parseP2pInviteAt(code: vec.canonicalCode, nowUnixSecs: Self.fixedNowSecs)
            XCTAssertEqual(parsed.preview, rawPreview, "\(vec.name): preview(link) must equal preview(raw)")

            // Neither P2pPairingInput nor P2pInviteSecret may leak the code or payload via
            // String(describing:), debugDescription, String(reflecting:), string interpolation, or dump().
            let payloadBody = invitePayloadBody(vec.canonicalCode)
            let parsedOutputs = [
                ("String(describing: parsed)", String(describing: parsed)),
                ("String(reflecting: parsed)", String(reflecting: parsed)),
                ("interpolated parsed", "\(parsed)"),
            ]
            for (label, text) in parsedOutputs {
                XCTAssertTrue(text.contains("<redacted>"), "\(vec.name): \(label) missing redaction marker: \(text)")
                XCTAssertFalse(text.contains(vec.canonicalCode), "\(vec.name): \(label) leaked canonicalCode")
                XCTAssertFalse(text.contains(payloadBody), "\(vec.name): \(label) leaked invite payload")
            }
            var dumpedParsed = ""
            dump(parsed, to: &dumpedParsed)
            XCTAssertFalse(dumpedParsed.contains(vec.canonicalCode), "\(vec.name): dump(parsed) leaked canonicalCode")
            XCTAssertFalse(dumpedParsed.contains(payloadBody), "\(vec.name): dump(parsed) leaked invite payload")

            let secretOutputs = [
                ("String(describing: secret)", String(describing: parsed.secret)),
                ("secret.description", parsed.secret.description),
                ("secret.debugDescription", parsed.secret.debugDescription),
                ("String(reflecting: secret)", String(reflecting: parsed.secret)),
                ("interpolated secret", "\(parsed.secret)"),
            ]
            for (label, text) in secretOutputs {
                XCTAssertTrue(text.contains("<redacted>"), "\(vec.name): \(label) missing redaction marker: \(text)")
                XCTAssertFalse(text.contains(vec.canonicalCode), "\(vec.name): \(label) leaked canonicalCode")
                XCTAssertFalse(text.contains(payloadBody), "\(vec.name): \(label) leaked invite payload")
            }

            if vec.fromLink {
                XCTAssertNil(vec.linkOnlyError, "\(vec.name): valid link vector must not declare link_only_error")
                let linkOnly = try parseP2pPairLinkAt(link: vec.input, nowUnixSecs: Self.fixedNowSecs)
                XCTAssertEqual(linkOnly.secret.reveal(), parsed.secret.reveal(), "\(vec.name): parseP2pPairLinkAt secret mismatch")
                XCTAssertEqual(linkOnly.preview, parsed.preview, "\(vec.name): parseP2pPairLinkAt preview mismatch")
                XCTAssertEqual(linkOnly.fromLink, parsed.fromLink, "\(vec.name): parseP2pPairLinkAt fromLink mismatch")
                let linkWall = try parseP2pPairLink(link: vec.input)
                XCTAssertEqual(linkWall.secret.reveal(), vec.canonicalCode)
                XCTAssertTrue(linkWall.fromLink)
            } else {
                let wantLinkOnly = vec.linkOnlyError ?? "not_hermes"
                XCTAssertEqual(vec.linkOnlyError, "not_hermes", "\(vec.name): raw vector must declare link_only_error")
                do {
                    _ = try parseP2pPairLinkAt(link: vec.input, nowUnixSecs: Self.fixedNowSecs)
                    XCTFail("\(vec.name): raw code must be rejected by parseP2pPairLinkAt")
                } catch let error as P2pPairingInputError {
                    XCTAssertEqual(errorCodeString(error), wantLinkOnly, "\(vec.name): expected \(wantLinkOnly)")
                }
            }
        }

        // Invalid vectors
        for vec in doc.invalid {
            do {
                _ = try parseP2pPairingInputAt(input: vec.input, nowUnixSecs: Self.fixedNowSecs)
                XCTFail("\(vec.name): invalid vector unexpectedly passed parseP2pPairingInputAt")
            } catch let error as P2pPairingInputError {
                XCTAssertEqual(
                    errorCodeString(error),
                    vec.error,
                    "\(vec.name): expected \(vec.error), got \(errorCodeString(error)) (\(error.message))"
                )
                XCTAssertEqual(error.hermesMessage, error.message, "\(vec.name): hermesMessage mismatch")
                XCTAssertFalse(error.message.isEmpty, "\(vec.name): error message must not be empty")
                XCTAssertFalse(error.message.contains("hermes-p2p-v1:"), "\(vec.name): message leaked invite prefix")
                XCTAssertFalse(error.message.contains("hermes-p2p://"), "\(vec.name): message leaked link prefix")
                if vec.input.count >= 16 {
                    let prefix = String(vec.input.prefix(16))
                    XCTAssertFalse(error.message.contains(prefix), "\(vec.name): message echoed input")
                }
                if vec.error == "unsupported_link" {
                    XCTAssertTrue(
                        error.message.lowercased().contains("update angelos"),
                        "\(vec.name): unsupported_link must advise updating Angelos: \(error.message)"
                    )
                }
            }

            let trimmed = trimOuterAsciiWhitespace(vec.input)
            let isRawInnerInvite = trimmed.utf8.count <= Self.maxInputBytes && trimmed.hasPrefix("hermes-p2p-v1:")
            if isRawInnerInvite {
                XCTAssertEqual(vec.linkOnlyError, "not_hermes", "\(vec.name): raw invalid vector must declare link_only_error")
            } else {
                XCTAssertNil(vec.linkOnlyError, "\(vec.name): non-raw invalid vector must not declare link_only_error")
            }
            let expectedLinkErr = vec.linkOnlyError ?? vec.error
            do {
                _ = try parseP2pPairLinkAt(link: vec.input, nowUnixSecs: Self.fixedNowSecs)
                XCTFail("\(vec.name): invalid vector unexpectedly passed parseP2pPairLinkAt")
            } catch let error as P2pPairingInputError {
                XCTAssertEqual(
                    errorCodeString(error),
                    expectedLinkErr,
                    "\(vec.name): parseP2pPairLinkAt expected \(expectedLinkErr), got \(errorCodeString(error))"
                )
            }
        }

        // Clock-skew expiry boundary via parseP2pPairingInputAt / parseP2pPairLinkAt
        let firstLink = try XCTUnwrap(doc.valid.first(where: \.fromLink))
        let preview = try parseP2pPairLinkAt(link: firstLink.input, nowUnixSecs: Self.fixedNowSecs).preview
        XCTAssertFalse(try parseP2pPairLinkAt(link: firstLink.input, nowUnixSecs: preview.expiresAt + 60).preview.likelyExpired)
        XCTAssertTrue(try parseP2pPairLinkAt(link: firstLink.input, nowUnixSecs: preview.expiresAt + 61).preview.likelyExpired)
    }

    func testRedeemP2pInviteSecretAcceptsOpaqueHandleAcrossFfi() async throws {
        let env = ProcessInfo.processInfo.environment
        let url = try Self.resolveVectorsFile(
            environment: env,
            fallbackCandidates: defaultFallbackCandidates(environment: env)
        )
        let data = try Data(contentsOf: url)
        let doc = try JSONDecoder().decode(VectorDocument.self, from: data)
        let firstLink = try XCTUnwrap(doc.valid.first(where: \.fromLink))
        let parsed = try parseP2pPairLinkAt(link: firstLink.input, nowUnixSecs: Self.fixedNowSecs)

        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-pairing-secret-redeem-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        final class NoopListener: P2pRedeemListener, @unchecked Sendable {
            func onStage(stage: P2pRedeemStage) {}
        }

        let manager = try MultiGatewayManager(configDir: dir.path)
        let client = HermesClient(manager: manager)
        do {
            _ = try await client.redeemP2pInviteSecret(
                secret: parsed.secret,
                gatewayName: nil,
                operatorName: "Victor",
                makeActive: false,
                timeoutMs: 5_000,
                listener: NoopListener()
            )
            XCTFail("Expected HermesError.Unavailable when no P2P transport is attached")
        } catch HermesError.Unavailable {
            // Expected: opaque secret crossed FFI and validated cleanly before transport check.
        }
    }
}
