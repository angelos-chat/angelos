import Foundation
import HermesCore

struct FormattedModelNoticeItem: Equatable {
    let symbolName: String?
    let headline: String?
    let body: String
    let footnote: String?
    let link: String?
}

struct FormattedModelSwitchNotice: Equatable {
    let title: String
    let items: [FormattedModelNoticeItem]
    let cancelLabel: String
    let confirmLabel: String
}

extension HermesAppModel.ModelConfirmation {
    /// Structured Grok Mono confirmation notice parsed by `hermes-core`.
    var notice: ModelSwitchNotice {
        modelSwitchNotice(message: message, targetModel: model)
    }
}

extension ExpensiveModelConfirmation {
    /// Structured Grok Mono confirmation notice parsed by `hermes-core`.
    var notice: ModelSwitchNotice {
        modelSwitchNotice(message: message, targetModel: request.model)
    }
}

extension ModelNoticeItem {
    /// SF Symbol for non-currency notice kinds; `.cost` renders a `$` glyph.
    var systemSymbolName: String? {
        switch self {
        case .contextCache: return "square.3.layers.3d"
        case .cost: return nil
        case .dataTraining: return "eye"
        case .other: return "info.circle"
        }
    }

    var formatted: FormattedModelNoticeItem {
        switch self {
        case let .contextCache(tokens, threshold, extra, link):
            var body: String
            if let tokens {
                body = "This chat holds about \(compactTokens(tokens: tokens)) tokens. The next reply re-reads all of it without the cache, a one-time full-price input cost."
            } else {
                body = "The next reply re-reads all of this chat without the cache, a one-time full-price input cost."
            }
            if let extra, !extra.isEmpty {
                body += " \(extra)"
            }
            let footnote = threshold.map {
                "Asks above \(compactTokens(tokens: $0)) tokens. Change \(contextCacheConfigKey()) in the gateway config, 0 turns this off."
            }
            return FormattedModelNoticeItem(
                symbolName: systemSymbolName,
                headline: "Large context",
                body: body,
                footnote: footnote,
                link: link
            )

        case let .cost(model, inputPrice, outputPrice, inputLimit, outputLimit, source, suggestion, extra, link):
            let modelName = model.flatMap { $0.isEmpty ? nil : $0 } ?? "This model"
            let input = inputPrice ?? "unknown"
            let output = outputPrice ?? "unknown"
            var body = "\(modelName) costs \(input) input and \(output) output per million tokens."
            if let suggestion, !suggestion.isEmpty {
                body += " did you mean to select \(suggestion)?"
            }
            if let extra, !extra.isEmpty {
                body += " \(extra)"
            }
            var footnote = "Asks above \(inputLimit) input or \(outputLimit) output."
            if let source, !source.isEmpty {
                footnote += " Pricing: \(source)."
            }
            return FormattedModelNoticeItem(
                symbolName: systemSymbolName,
                headline: "Expensive model",
                body: body,
                footnote: footnote,
                link: link
            )

        case let .dataTraining(text, link):
            return FormattedModelNoticeItem(
                symbolName: systemSymbolName,
                headline: "Trains on your data",
                body: text,
                footnote: nil,
                link: link
            )

        case let .other(text, link):
            return FormattedModelNoticeItem(
                symbolName: systemSymbolName,
                headline: nil,
                body: text,
                footnote: nil,
                link: link
            )
        }
    }
}

extension ModelSwitchNotice {
    var formatted: FormattedModelSwitchNotice {
        let title: String
        if let model = targetModel, !model.isEmpty {
            title = "Switch to \(model)?"
        } else {
            title = "Switch model?"
        }
        return FormattedModelSwitchNotice(
            title: title,
            items: items.map(\.formatted),
            cancelLabel: "Cancel",
            confirmLabel: "Switch anyway"
        )
    }
}
