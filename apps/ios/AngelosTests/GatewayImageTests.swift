import Foundation
import HermesCore
import XCTest
#if canImport(UIKit)
import UIKit
#endif
@testable import Angelos

/// The gateway refuses a picture by its file name's suffix, so what it does not take goes as JPEG.
@MainActor
final class GatewayImageTests: XCTestCase {
    func testOnlyWhatTheGatewayRefusesBecomesJPEG() async {
        for name in ["a.png", "a.jpg", "a.JPEG", "a.gif", "a.webp"] {
            XCTAssertFalse(GatewayImage.needsJPEG(filename: name, mime: ComposerAttachment.mime(forFilename: name)), name)
        }
        for name in ["IMG_0001.HEIC", "a.heif", "scan.tiff", "a.bmp"] {
            XCTAssertTrue(GatewayImage.needsJPEG(filename: name, mime: "image/x"), name)
        }
        XCTAssertFalse(GatewayImage.needsJPEG(filename: "Attachment", mime: "image/png"))
        XCTAssertTrue(GatewayImage.needsJPEG(filename: "Attachment", mime: "image/heic"))
        XCTAssertEqual(GatewayImage.jpegName(for: "IMG_0001.HEIC"), "IMG_0001.jpg")
        XCTAssertEqual(GatewayImage.jpegName(for: ""), "Photo.jpg")
    }

    #if canImport(UIKit)
    private func connectedModel(_ fake: FakeGatewayClient) async throws -> HermesAppModel {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("angelos-image-\(UUID().uuidString)")
        let suite = "hermes-image-tests-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let model = HermesAppModel(manager: try MultiGatewayManager(configDir: dir.path), client: fake, defaults: defaults)
        model.localDraftStore = LocalDraftStore(directory: dir)
        addTeardownBlock { @MainActor in
            model.shutdown()
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: dir)
        }
        try model.addGateway(GatewayConfig(
            id: "g1", name: "G1", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        for _ in 0..<400 where !model.isConnected("g1") { try await Task.sleep(for: .milliseconds(5)) }
        return model
    }

    func testASharedHEICPhotoReachesTheGatewayAsJPEG() async throws {
        let picture = UIGraphicsImageRenderer(size: CGSize(width: 32, height: 24)).image { context in
            UIColor.red.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 32, height: 24))
        }
        let heic = try XCTUnwrap(picture.heicData())
        let png = try XCTUnwrap(picture.pngData())
        let fake = FakeGatewayClient()
        let model = try await connectedModel(fake)
        model.newSession(gatewayId: "g1", profile: "default")
        let tabId = try XCTUnwrap(model.selectedTabId)
        model.addAttachment(ComposerAttachment(filename: "IMG_0001.HEIC", data: heic, mime: "image/heic"), to: tabId)
        model.addAttachment(ComposerAttachment(filename: "shot.png", data: png, mime: "image/png"), to: tabId)

        let sent = await model.submit("Look", in: tabId)
        XCTAssertTrue(sent)
        XCTAssertEqual(fake.attachedImages.map(\.filename), ["IMG_0001.jpg", "shot.png"])
        let first = try XCTUnwrap(Data(base64Encoded: fake.attachedImages[0].contentBase64))
        XCTAssertEqual([UInt8](first.prefix(3)), [0xFF, 0xD8, 0xFF], "JPEG bytes under a JPEG name")
        XCTAssertNotNil(UIImage(data: first))
        XCTAssertEqual(fake.attachedImages[1].contentBase64, png.base64EncodedString(), "what the gateway takes goes unchanged")
    }

    /// A portrait iPhone photo is stored lying down with a note to turn it: the JPEG is upright
    /// in its pixels, at the same size.
    func testATurnedPhotoIsDrawnUpright() throws {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let lying = UIGraphicsImageRenderer(size: CGSize(width: 40, height: 20), format: format).image { context in
            UIColor.blue.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 40, height: 20))
        }
        let portrait = UIImage(cgImage: try XCTUnwrap(lying.cgImage), scale: 1, orientation: .right)
        let stored = try XCTUnwrap(portrait.heicData())
        XCTAssertEqual(UIImage(data: stored)?.imageOrientation, .right, "the test photo is not turned: it tests nothing")

        let image = try XCTUnwrap(UIImage(data: try XCTUnwrap(GatewayImage.jpeg(stored))))
        XCTAssertEqual(image.imageOrientation, .up)
        XCTAssertEqual(image.cgImage.map { [$0.width, $0.height] }, [20, 40])
    }

    func testAPictureThatCannotBeReadStopsTheSendAndSaysSo() async throws {
        let fake = FakeGatewayClient()
        let model = try await connectedModel(fake)
        model.newSession(gatewayId: "g1", profile: "default")
        let tabId = try XCTUnwrap(model.selectedTabId)
        model.addAttachment(ComposerAttachment(filename: "broken.heic", data: Data([1, 2, 3]), mime: "image/heic"), to: tabId)

        let sent = await model.submit("Look", in: tabId)
        XCTAssertFalse(sent)
        XCTAssertTrue(fake.calls("submitPrompt").isEmpty)
        XCTAssertEqual(model.lastError, "broken.heic could not be read as a photo.")
        XCTAssertEqual(model.attachments[tabId]?.count, 1)
    }
    #endif
}
