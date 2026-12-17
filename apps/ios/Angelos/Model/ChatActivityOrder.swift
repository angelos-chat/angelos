enum ChatActivityOrder {
    /// Keep the incoming order for ties. A timestamp of zero still sorts ahead of a missing one.
    static func newestFirst<Row>(_ rows: [Row], by activity: (Row) -> UInt64?) -> [Row] {
        rows.sorted { lhs, rhs in
            guard let left = activity(lhs) else { return false }
            guard let right = activity(rhs) else { return true }
            return left > right
        }
    }
}
