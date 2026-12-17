import HermesCore
import SwiftUI

/// Sheet/`confirmationDialog`-free Grok Mono confirmation card for gateway model-switch notices.
struct ModelSwitchNoticeCard: View {
    let notice: ModelSwitchNotice
    let onCancel: () -> Void
    let onConfirm: () -> Void

    var body: some View {
        let formatted = notice.formatted
        VStack(alignment: .leading, spacing: 16) {
            Text(formatted.title)
                .font(AppFont.ui(.body, .semibold))
                .foregroundStyle(AppTheme.text)

            ForEach(Array(formatted.items.enumerated()), id: \.offset) { _, item in
                HStack(alignment: .top, spacing: 12) {
                    leadingGlyph(symbolName: item.symbolName)

                    VStack(alignment: .leading, spacing: 4) {
                        if let headline = item.headline, !headline.isEmpty {
                            Text(headline)
                                .font(AppFont.ui(.subheadline, .medium))
                                .foregroundStyle(AppTheme.text)
                        }
                        if !item.body.isEmpty {
                            Text(item.body)
                                .font(AppFont.subheadline)
                                .foregroundStyle(AppTheme.text)
                        }
                        if let footnote = item.footnote {
                            Text(footnote)
                                .font(AppFont.caption)
                                .foregroundStyle(AppTheme.faint)
                        }
                        if let link = item.link, let url = URL(string: link) {
                            Link(link, destination: url)
                                .font(AppFont.caption)
                                .underline()
                                .foregroundStyle(AppTheme.text)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }

            HStack(spacing: 8) {
                Spacer(minLength: 0)
                Button(formatted.cancelLabel, role: .cancel, action: onCancel)
                    .font(AppFont.ui(.subheadline, .medium))
                    .foregroundStyle(AppTheme.text)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                Button(action: onConfirm) {
                    Text(formatted.confirmLabel)
                        .font(AppFont.ui(.subheadline, .medium))
                        .foregroundStyle(AppTheme.onAccent)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                        .background(AppTheme.accent, in: Capsule())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(20)
        .frame(maxWidth: 420, alignment: .leading)
        .background(AppTheme.surface, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(AppTheme.border, lineWidth: 1)
        )
    }

    @ViewBuilder
    private func leadingGlyph(symbolName: String?) -> some View {
        ZStack {
            Circle()
                .fill(AppTheme.surfaceAlt)
                .frame(width: 28, height: 28)
            if let symbol = symbolName {
                Image(systemName: symbol)
                    .font(AppFont.symbol(size: 13, weight: .medium))
                    .foregroundStyle(AppTheme.muted)
            } else {
                Text("$")
                    .font(AppFont.ui(.caption, .medium))
                    .foregroundStyle(AppTheme.muted)
            }
        }
    }
}

private struct ModelSwitchNoticeOverlayModifier<Item: Identifiable>: ViewModifier {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let item: Item?
    let notice: (Item) -> ModelSwitchNotice
    let onCancel: () -> Void
    let onConfirm: (Item) -> Void

    func body(content: Content) -> some View {
        ZStack {
            content
            if let current = item {
                AppTheme.scrim
                    .ignoresSafeArea()
                    .onTapGesture(perform: onCancel)
                    .transition(.opacity)

                ModelSwitchNoticeCard(
                    notice: notice(current),
                    onCancel: onCancel,
                    onConfirm: { onConfirm(current) }
                )
                .padding(.horizontal, 24)
                .transition(reduceMotion ? .opacity : .opacity.combined(with: .scale(scale: 0.96)))
                .zIndex(1)
            }
        }
        .animation(Motion.reduced(reduceMotion, Motion.smooth), value: item != nil)
    }
}

extension View {
    /// Presents a custom Grok Mono model-switch confirmation card over `AppTheme.scrim`.
    func modelSwitchNoticeCard<Item: Identifiable>(
        item: Item?,
        notice: @escaping (Item) -> ModelSwitchNotice,
        onCancel: @escaping () -> Void,
        onConfirm: @escaping (Item) -> Void
    ) -> some View {
        modifier(
            ModelSwitchNoticeOverlayModifier(
                item: item,
                notice: notice,
                onCancel: onCancel,
                onConfirm: onConfirm
            )
        )
    }
}
