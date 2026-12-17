import Foundation

struct UsageReport: Equatable, Sendable {
    enum Row: Equatable, Sendable {
        case markdown(MarkdownBlock)
        case quota(Quota)
    }

    /// Contiguous presentation segments, collapsing adjacent markdown blocks into one selectable text block.
    enum Segment: Equatable, Sendable {
        case markdown([MarkdownBlock])
        case quota(Quota)
    }

    var segments: [Segment] {
        var result: [Segment] = []
        var buffer: [MarkdownBlock] = []
        func flushMarkdown() {
            guard !buffer.isEmpty else { return }
            result.append(.markdown(buffer))
            buffer.removeAll()
        }
        for row in rows {
            switch row {
            case .markdown(let block):
                buffer.append(block)
            case .quota(let quota):
                flushMarkdown()
                result.append(.quota(quota))
            }
        }
        flushMarkdown()
        return result
    }

    struct Quota: Equatable, Sendable {
        let label: String
        let remaining: String
        let remainingFraction: Double
        let used: String
        let reset: String?

        init?(_ line: String) {
            let pattern = #/(?<label>.+):\s+(?<remaining>[0-9]+(?:\.[0-9]+)?)% remaining\s+\((?<used>[0-9]+(?:\.[0-9]+)?)% used\)(?:\s*[·•]\s*(?<reset>.+))?/#
            guard let match = line.trimmingCharacters(in: .whitespaces).wholeMatch(of: pattern),
                  let percent = Double(match.remaining), (0...100).contains(percent),
                  let spent = Double(match.used), (0...100).contains(spent) else { return nil }
            label = String(match.label)
            remaining = "\(match.remaining)%"
            remainingFraction = percent / 100
            used = "\(match.used)%"
            reset = match.reset.map(String.init)
        }
    }

    let id = UUID()
    let text: String
    let rows: [Row]

    init(text: String) {
        self.text = text
        var rows: [Row] = []
        for block in MarkdownBlock.parse(text) {
            guard case .paragraph(let paragraph) = block else {
                rows.append(.markdown(block))
                continue
            }
            var lines: [String] = []
            func flushText() {
                guard !lines.isEmpty else { return }
                rows.append(.markdown(.paragraph(lines.joined(separator: "\n"))))
                lines.removeAll()
            }
            for line in MarkdownBlock.splitLines(paragraph) {
                if let quota = Quota(line) {
                    flushText()
                    rows.append(.quota(quota))
                } else {
                    lines.append(line)
                }
            }
            flushText()
        }
        self.rows = rows
    }
}
