import HermesCore
import SwiftUI

/// Shows what `ConnectionDisplay.resolve` says of a gateway. The model moves the time it goes by
/// at the 1.5 s / 5 s debounce thresholds only (`connectionLooks`), so brief wakes and reconnects
/// produce zero UI flicker. `content` may show nothing (in a list, no row at all).
struct DebouncedConnectionView<Content: View>: View {
    @Environment(HermesAppModel.self) private var model
    let gatewayId: String
    let isRunning: Bool
    let transport: ConnectionDisplay.TransportHint
    @ViewBuilder let content: (ConnectionDisplay.Presentation) -> Content

    var body: some View {
        content(model.connectionBanner(
            for: gatewayId,
            isRunning: isRunning,
            at: model.connectionLooks[gatewayId],
            transport: transport
        ))
    }
}

/// Thin 2 pt indeterminate progress bar shown at the top of a loaded chat while a history reload
/// is in flight instead of replacing visible rows with a skeleton. Reduce Motion: the bar stands
/// still in the middle.
struct IndeterminateTopBar: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var animating = false

    var body: some View {
        GeometryReader { proxy in
            let barWidth = max(48, proxy.size.width * 0.35)
            ZStack(alignment: .leading) {
                Rectangle()
                    .fill(AppTheme.accentLine)
                Capsule()
                    .fill(AppTheme.accent)
                    .frame(width: barWidth)
                    .offset(x: reduceMotion ? (proxy.size.width - barWidth) / 2 : (animating ? proxy.size.width : -barWidth))
            }
            .clipped()
            .onAppear {
                guard !reduceMotion else { return }
                withAnimation(.easeInOut(duration: 1.1).repeatForever(autoreverses: false)) {
                    animating = true
                }
            }
        }
        .frame(height: 2)
        .accessibilityLabel("Updating messages")
        .allowsHitTesting(false)
    }
}
