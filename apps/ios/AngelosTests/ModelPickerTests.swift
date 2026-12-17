import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// What the model picker lists (`ModelOptions.pickerSections`), and Android's "Hide Nous Research
/// models": this device's own choice, off until chosen (`HermesAppModel.setHidesNousModels`).
@MainActor
final class ModelPickerTests: XCTestCase {
    private var options: ModelOptions {
        ModelOptions(model: "hermes-4-70b", provider: "nous", providers: [
            ModelProvider(slug: "nous", name: "Nous Research", models: ["hermes-4-70b", "hermes-4-405b"], isCurrent: true,
                          authenticated: true, warning: nil),
            ModelProvider(slug: "openrouter", name: "OpenRouter", models: ["nousresearch/hermes-3", "gpt-5"], isCurrent: false,
                          authenticated: true, warning: nil),
        ])
    }

    func testHidingNousModelsLeavesOutThatProviderAlone() async {
        XCTAssertEqual(options.pickerSections(matching: "", hidingNous: false).map(\.id), ["nous", "openrouter"])
        let shown = options.pickerSections(matching: "", hidingNous: true)
        XCTAssertEqual(shown.map(\.id), ["openrouter"])
        XCTAssertEqual(shown.first?.models, ["nousresearch/hermes-3", "gpt-5"], "a Nous model under another provider stays")
        XCTAssertEqual(options.pickerSections(matching: " HERMES ", hidingNous: false).map(\.models),
                       [["hermes-4-70b", "hermes-4-405b"], ["nousresearch/hermes-3"]], "the search ignores case and the spaces around it")
        XCTAssertEqual(options.pickerSections(matching: "405", hidingNous: true), [])
        XCTAssertEqual(options.nousModelCount, 2, "what hiding leaves out, so an empty picker can say why")

        XCTAssertTrue(options.hidesCurrentModel(provider: "nous", hidingNous: true))
        XCTAssertTrue(options.hidesCurrentModel(provider: nil, hidingNous: true), "no provider named yet: the gateway's current one")
        XCTAssertFalse(options.hidesCurrentModel(provider: "openrouter", hidingNous: true))
        XCTAssertFalse(options.hidesCurrentModel(provider: "nous", hidingNous: false))
    }

    func testTheChoiceIsOffUntilChosenAndKeptOnTheDevice() async throws {
        let configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let suite = "hermes-model-picker-tests-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: configDir)
        }
        func launch() throws -> HermesAppModel {
            HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: FakeGatewayClient(), defaults: defaults)
        }

        let first = try launch()
        XCTAssertFalse(first.hidesNousModels, "off until chosen")
        first.setHidesNousModels(true)
        XCTAssertTrue(first.hidesNousModels)
        first.shutdown()

        let second = try launch()
        XCTAssertTrue(second.hidesNousModels, "kept for the next launch")
        second.setHidesNousModels(false)
        second.shutdown()

        let third = try launch()
        XCTAssertFalse(third.hidesNousModels)
        third.shutdown()
    }
}
