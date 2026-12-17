import Foundation

/// The main window's size, in points.
public struct WindowSize: Equatable, Sendable {
    public var width: Double
    public var height: Double

    public init(width: Double, height: Double) {
        self.width = width
        self.height = height
    }
}

/// The main window's first-launch size, as desktop sizes its main window
/// (`apps/desktop/electron/window-state.ts:121-141` `windowSize('normal', workArea)`): 88 % of the
/// screen's usable area, at least 1280 × 820 and at most 1760 × 1100, and never larger than that
/// area. It is only a default: SwiftUI restores the size the user left a window at, and the user
/// can resize down to `minimum`.
public enum MainWindowGeometry {
    /// The smallest content size the layout (sidebar, chat, composer) still works at:
    /// fits sidebar + single-pane detail, split detail alone, or single-pane detail + right rail
    /// without squeezing any visible column below its minimum.
    public static let minimum = WindowSize(width: 820, height: 520)
    /// Used when no screen is known.
    public static let fallback = WindowSize(width: 1280, height: 820)

    public static let sidebarMinWidth = 230.0
    public static let sidebarIdealWidth = 280.0
    public static let sidebarMaxWidth = 380.0

    public static let singlePaneDetailMinWidth = 360.0
    public static let singlePaneDetailIdealWidth = 560.0

    public static let splitPaneMinWidth = 300.0
    /// Two split panes (`splitPaneMinWidth` each) plus the `HSplitView` divider (~10 pt).
    public static let splitDetailMinWidth = 610.0
    public static let splitDetailIdealWidth = 660.0

    public static let inspectorMinWidth = 260.0
    public static let inspectorIdealWidth = 340.0
    public static let inspectorMaxWidth = 560.0

    /// Margin before the sum of visible column minimums so AppKit never squeezes or clips the
    /// sidebar near a threshold.
    public static let collapseBuffer = 20.0

    static let share = 0.88
    static let floor = WindowSize(width: 1280, height: 820)
    static let ceiling = WindowSize(width: 1760, height: 1100)
    /// `.defaultSize` sizes the content; the title bar and the unified toolbar sit above it
    /// (about 52 pt together; a bare title bar is 28 pt).
    static let titleBarAllowance = 52.0

    /// `visible` is the screen's frame minus the menu bar and Dock (`NSScreen.visibleFrame`).
    public static func defaultSize(visible: WindowSize?) -> WindowSize {
        guard let visible, visible.width > 0, visible.height > titleBarAllowance else { return fallback }
        let area = WindowSize(width: visible.width, height: visible.height - titleBarAllowance)
        func fit(_ room: Double, _ low: Double, _ high: Double) -> Double {
            min(min(max((room * share).rounded(), low), high), room)
        }
        return WindowSize(
            width: fit(area.width, floor.width, ceiling.width),
            height: fit(area.height, floor.height, ceiling.height)
        )
    }
}

/// Width-driven column visibility for `ContentView` so `NavigationSplitView` always holds valid
/// column minimums without squeezing or clipping the sidebar off the leading edge.
public struct MainWindowLayout: Equatable, Sendable {
    public var detailMinWidth: Double
    public var detailIdealWidth: Double
    public var suppressesRail: Bool
    public var sidebarVisible: Bool
    public var sidebarAutoCollapsed: Bool

    public init(
        detailMinWidth: Double,
        detailIdealWidth: Double,
        suppressesRail: Bool,
        sidebarVisible: Bool,
        sidebarAutoCollapsed: Bool
    ) {
        self.detailMinWidth = detailMinWidth
        self.detailIdealWidth = detailIdealWidth
        self.suppressesRail = suppressesRail
        self.sidebarVisible = sidebarVisible
        self.sidebarAutoCollapsed = sidebarAutoCollapsed
    }

    public static func detailMinWidth(hasSplit: Bool) -> Double {
        hasSplit ? MainWindowGeometry.splitDetailMinWidth : MainWindowGeometry.singlePaneDetailMinWidth
    }

    public static func detailIdealWidth(hasSplit: Bool) -> Double {
        hasSplit ? MainWindowGeometry.splitDetailIdealWidth : MainWindowGeometry.singlePaneDetailIdealWidth
    }

    /// Minimum window width needed to show the sidebar and detail column together without the right rail.
    public static func sidebarThreshold(hasSplit: Bool) -> Double {
        MainWindowGeometry.sidebarMinWidth + detailMinWidth(hasSplit: hasSplit) + MainWindowGeometry.collapseBuffer
    }

    /// Minimum window width needed to show the right rail alongside the detail column (and the
    /// sidebar when `sidebarVisible` is true).
    public static func railThreshold(hasSplit: Bool, sidebarVisible: Bool) -> Double {
        (sidebarVisible ? MainWindowGeometry.sidebarMinWidth : 0)
            + detailMinWidth(hasSplit: hasSplit)
            + MainWindowGeometry.inspectorMinWidth
            + MainWindowGeometry.collapseBuffer
    }

    public static func shouldCollapseSidebar(windowWidth: Double, hasSplit: Bool) -> Bool {
        guard windowWidth > 0 else { return false }
        return windowWidth < sidebarThreshold(hasSplit: hasSplit)
    }

    public static func shouldCloseSplitToShowSidebar(windowWidth: Double, hasSplit: Bool) -> Bool {
        hasSplit && shouldCollapseSidebar(windowWidth: windowWidth, hasSplit: true)
    }

    /// Resolves column visibility at `windowWidth`: suppresses the right rail before collapsing the
    /// sidebar, collapses the sidebar only when even `sidebar + detail` would violate minimums,
    /// and re-expands an auto-collapsed sidebar once width allows it.
    public static func resolve(
        windowWidth: Double,
        hasSplit: Bool,
        sidebarVisible: Bool,
        sidebarAutoCollapsed: Bool
    ) -> MainWindowLayout {
        let detailMin = detailMinWidth(hasSplit: hasSplit)
        let detailIdeal = detailIdealWidth(hasSplit: hasSplit)

        guard windowWidth > 0 else {
            return MainWindowLayout(
                detailMinWidth: detailMin,
                detailIdealWidth: detailIdeal,
                suppressesRail: false,
                sidebarVisible: sidebarVisible,
                sidebarAutoCollapsed: sidebarAutoCollapsed
            )
        }

        let nextSidebarVisible: Bool
        let nextAutoCollapsed: Bool
        if shouldCollapseSidebar(windowWidth: windowWidth, hasSplit: hasSplit) {
            nextSidebarVisible = false
            nextAutoCollapsed = sidebarVisible || sidebarAutoCollapsed
        } else if sidebarAutoCollapsed {
            nextSidebarVisible = true
            nextAutoCollapsed = false
        } else {
            nextSidebarVisible = sidebarVisible
            nextAutoCollapsed = false
        }

        let suppressesRail = windowWidth < railThreshold(hasSplit: hasSplit, sidebarVisible: nextSidebarVisible)

        return MainWindowLayout(
            detailMinWidth: detailMin,
            detailIdealWidth: detailIdeal,
            suppressesRail: suppressesRail,
            sidebarVisible: nextSidebarVisible,
            sidebarAutoCollapsed: nextAutoCollapsed
        )
    }
}
