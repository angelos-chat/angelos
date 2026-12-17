import HermesCore
import XCTest
@testable import Angelos

final class ModelSwitchNoticeTests: XCTestCase {
    func testModelConfirmationBuildsStructuredNotice() {
        let raw = """
        !!! LARGE CONTEXT MODEL SWITCH !!!

        This session holds ~337,103 tokens of context.
        Switching to claude-opus-5-5 makes the next reply re-read all of it uncached (providers key prompt caches per model) — a one-time full-price input cost.

        Threshold: model.switch_context_confirm_tokens (currently 100,000; 0 disables this check).
        Confirm only if you intend to switch now.
        """
        let confirmation = HermesAppModel.ModelConfirmation(
            ref: SessionRef(gatewayId: "g1", sessionId: "s1"),
            model: "claude-opus-5-5",
            provider: "anthropic",
            message: raw
        )

        let notice = confirmation.notice
        XCTAssertEqual(notice.targetModel, "claude-opus-5-5")
        XCTAssertEqual(
            notice.items,
            [
                .contextCache(
                    tokens: 337_103,
                    threshold: 100_000,
                    extra: nil,
                    link: nil
                ),
            ]
        )

        let formatted = notice.formatted
        XCTAssertEqual(formatted.title, "Switch to claude-opus-5-5?")
        XCTAssertEqual(formatted.confirmLabel, "Switch anyway")
        XCTAssertEqual(formatted.items.count, 1)
        XCTAssertEqual(formatted.items[0].symbolName, "square.3.layers.3d")
        XCTAssertEqual(formatted.items[0].headline, "Large context")
        XCTAssertEqual(
            formatted.items[0].body,
            "This chat holds about 337K tokens. The next reply re-reads all of it without the cache, a one-time full-price input cost."
        )
        XCTAssertEqual(
            formatted.items[0].footnote,
            "Asks above 100K tokens. Change model.switch_context_confirm_tokens in the gateway config, 0 turns this off."
        )
    }

    func testExpensiveModelConfirmationBuildsStructuredNotice() {
        let raw = """
        !!! EXPENSIVE MODEL WARNING !!!

        gpt-5-pro has known pricing above Hermes' safety threshold.
        Input tokens: $30.00/M
        Output tokens: $120.00/M
        Threshold: more than $20/M input tokens or more than $100/M output tokens.
        Pricing source: models.dev.
        Confirm only if you intend to use this model.
        """
        let request = ModelAssignmentRequest(
            scope: "main",
            provider: "openai",
            model: "gpt-5-pro",
            reasoningEffort: .untouched,
            baseUrl: "",
            apiKey: "",
            confirmExpensiveModel: false,
            profile: "default"
        )
        let confirmation = ExpensiveModelConfirmation(request: request, message: raw)

        let notice = confirmation.notice
        XCTAssertEqual(notice.targetModel, "gpt-5-pro")
        XCTAssertEqual(
            notice.items,
            [
                .cost(
                    model: "gpt-5-pro",
                    inputPrice: "$30.00",
                    outputPrice: "$120.00",
                    inputLimit: "$20/M",
                    outputLimit: "$100/M",
                    source: "models.dev",
                    suggestion: nil,
                    extra: nil,
                    link: nil
                ),
            ]
        )

        let formatted = notice.formatted
        XCTAssertEqual(formatted.title, "Switch to gpt-5-pro?")
        XCTAssertEqual(formatted.confirmLabel, "Switch anyway")
        XCTAssertEqual(formatted.items.count, 1)
        XCTAssertNil(formatted.items[0].symbolName)
        XCTAssertEqual(formatted.items[0].headline, "Expensive model")
        XCTAssertEqual(formatted.items[0].body, "gpt-5-pro costs $30.00 input and $120.00 output per million tokens.")
        XCTAssertEqual(formatted.items[0].footnote, "Asks above $20/M input or $100/M output. Pricing: models.dev.")
        XCTAssertEqual(ModelNoticeItem.dataTraining(text: "x", link: nil).systemSymbolName, "eye")
        XCTAssertEqual(ModelNoticeItem.other(text: "x", link: nil).systemSymbolName, "info.circle")
    }
}
