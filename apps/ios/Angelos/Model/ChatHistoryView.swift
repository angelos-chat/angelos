import Foundation

/// What a chat shows while its live history is not in (§3o.B), the same on every app: the
/// skeleton with nothing to show yet; the rows on screen (the device's copy, or the history before
/// a reload) under "Loading new messages…" while it loads; those rows with the failure and Retry
/// when the read fails; the failure screen with nothing to show. Sending waits for the live
/// history.
enum ChatHistoryView: Equatable, Sendable {
    case skeleton
    case loadingNew
    case loadNewFailed(String)
    case failed(String)
    case live

    /// The indicator's words: what is happening, and why Send waits.
    static let loadingNewText = "Loading new messages… You can send once they’re in."
    static let loadNewFailedText = "Couldn’t load new messages."

    static func of(hasRows: Bool, loading: Bool, error: String?) -> ChatHistoryView {
        if loading { return hasRows ? .loadingNew : .skeleton }
        if let error { return hasRows ? .loadNewFailed(error) : .failed(error) }
        return .live
    }

    /// Sending waits until the live history is in.
    var sendReady: Bool { self == .live }

    /// Why the history could not be read, with rows on screen or without.
    var failure: String? {
        switch self {
        case .loadNewFailed(let error), .failed(let error): error
        default: nil
        }
    }
}

extension HermesAppModel {
    /// `tab`'s `ChatHistoryView`: a bot's chat still being confirmed loads too, and a bot open that
    /// failed under its copy is that chat's failure.
    func historyView(for tab: ChatTab) -> ChatHistoryView {
        // A bot's placeholder (round 2): the skeleton until the gateway names the chat, or why it
        // could not; never sendable.
        if tab.isBotPlaceholder, let ref = tab.ref {
            if let failure = bots.openFailed[ref] { return .failed(failure.message) }
            return .skeleton
        }
        guard let ref = tab.ref, let session = sessionBox(for: ref) else { return .live }
        let loading = session.historyLoading || bots.confirming[ref] != nil
        let error = session.historyLoadError ?? bots.openFailed[ref]?.message
        return .of(hasRows: !session.entries.isEmpty, loading: loading, error: error)
    }

    /// Whether `tab`'s composer may send: a draft always (it has no history yet), a chat once its
    /// live history is in.
    func historyReady(for tab: ChatTab) -> Bool {
        historyView(for: tab).sendReady
    }

    /// Retry for a chat whose history could not be read. A bot's chat whose open failed opens the
    /// bot again, as the tap did; any other chat is read again.
    func retryHistory(_ ref: SessionRef) async {
        if let failure = bots.openFailed[ref], let bot = bot(failure.botId) {
            await openBotChat(bot)
        } else if !ref.sessionId.isEmpty {
            // A bot's placeholder has no chat of its own to read.
            await resync(ref)
        }
    }
}
