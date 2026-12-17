//! Markdown table column width layout (auto table layout, CSS `table-layout: auto` style)
//! shared by the apps. Pure; the phones call `markdown_table_column_widths` through UniFFI and
//! the desktop hands `markdown_table_column_flex`'s terms to its flexbox.

/// Minimum column width in pt/dp, padding included.
pub const TABLE_MIN_COL: f64 = 44.0;

/// Maximum share of the available width that a single column's unbreakable word (`min`) may
/// claim before breaking mid-word instead of forcing a horizontal scroll.
pub const TABLE_MAX_WORD_FRACTION: f64 = 0.45;

/// Laid-out column widths (in the caller's units, pt or dp) and whether the table must scroll
/// sideways inside its frame.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TableWidths {
    pub widths: Vec<f64>,
    pub scrolls: bool,
}

fn sanitize(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// Computes auto-layout column widths for a markdown table.
///
/// For each column:
/// - `min` is its widest unbreakable word (padding included), capped at 45% of `available` and
///   clamped to `[44, eff_max]` so long URLs or paths wrap mid-word instead of forcing a scroll.
/// - `max` is its widest cell on one line (padding included), raised to at least `44`.
///
/// Three regimes when `available > 0`:
/// 1. `sum(max) <= available`: columns grow proportionally to fill `available`; `scrolls = false`.
/// 2. `sum(min) < available < sum(max)`: columns fit `available` exactly via
///    `min + (max - min) * k` where `k = (available - sum(min)) / (sum(max) - sum(min))`;
///    `scrolls = false`.
/// 3. `sum(min) >= available`: columns keep their `min` widths and the table scrolls sideways;
///    `scrolls = true`.
///
/// When `available <= 0` (not measured yet), returns the `max` widths (at least `44`) with
/// `scrolls = true`. Empty input returns empty widths with `scrolls = false`.
#[uniffi::export]
pub fn markdown_table_column_widths(
    min: Vec<f64>,
    max: Vec<f64>,
    available: f64,
) -> TableWidths {
    let n = min.len().min(max.len());
    if n == 0 {
        return TableWidths {
            widths: Vec::new(),
            scrolls: false,
        };
    }

    let eff_max: Vec<f64> = max[..n]
        .iter()
        .map(|&w| sanitize(w).max(TABLE_MIN_COL))
        .collect();

    if !available.is_finite() || available <= 0.0 {
        return TableWidths {
            widths: eff_max,
            scrolls: true,
        };
    }

    let max_word = available * TABLE_MAX_WORD_FRACTION;
    let eff_min: Vec<f64> = min[..n]
        .iter()
        .zip(&eff_max)
        .map(|(&lo, &hi)| sanitize(lo).min(max_word).max(TABLE_MIN_COL).min(hi))
        .collect();

    let sum_max: f64 = eff_max.iter().sum();
    if sum_max <= available {
        let scale = available / sum_max;
        return TableWidths {
            widths: eff_max.iter().map(|&w| w * scale).collect(),
            scrolls: false,
        };
    }

    let sum_min: f64 = eff_min.iter().sum();
    if sum_min < available {
        let k = (available - sum_min) / (sum_max - sum_min);
        return TableWidths {
            widths: eff_min
                .iter()
                .zip(&eff_max)
                .map(|(&lo, &hi)| lo + (hi - lo) * k)
                .collect(),
            scrolls: false,
        };
    }

    TableWidths {
        widths: eff_min,
        scrolls: true,
    }
}

/// One column's terms for a flexbox row that lays the table out as `markdown_table_column_widths`
/// does, for an app whose layout engine learns the width only while laying out (the desktop).
/// Every row is a flex row of cells carrying its column's terms, so the columns line up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableColumnFlex {
    /// `flex-basis`: the column's `max` (its widest cell on one line), at least `44`.
    pub basis: f64,
    /// `flex-grow`: a table that fits grows in proportion to `max`.
    pub grow: f64,
    /// `flex-shrink`: scaled by the basis it gives up `max - min`, so a table that doesn't fit
    /// lands on `min + (max - min) * k`.
    pub shrink: f64,
    /// `min-width`: the column's `min`. A row is at least the sum of these wide; wider than the
    /// frame, it scrolls.
    pub min: f64,
}

/// `markdown_table_column_widths` as flexbox terms. `available` only caps a column's unbreakable
/// word at 45% of it, so a width a frame old is good enough; `<= 0` (not known yet) caps nothing.
pub fn markdown_table_column_flex(min: &[f64], max: &[f64], available: f64) -> Vec<TableColumnFlex> {
    let max_word = if available.is_finite() && available > 0.0 {
        available * TABLE_MAX_WORD_FRACTION
    } else {
        f64::INFINITY
    };
    min.iter()
        .zip(max)
        .map(|(&lo, &hi)| {
            let hi = sanitize(hi).max(TABLE_MIN_COL);
            let lo = sanitize(lo).min(max_word).max(TABLE_MIN_COL).min(hi);
            TableColumnFlex {
                basis: hi,
                grow: hi,
                shrink: (hi - lo) / hi,
                min: lo,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f64, expected: f64, tol: f64) {
        assert!(
            (actual - expected).abs() <= tol,
            "expected {expected} ± {tol}, got {actual}"
        );
    }

    #[test]
    fn empty_input_returns_empty() {
        let result = markdown_table_column_widths(vec![], vec![], 360.0);
        assert!(result.widths.is_empty());
        assert!(!result.scrolls);
    }

    #[test]
    fn unmeasured_available_returns_max_widths_and_scrolls() {
        let zero = markdown_table_column_widths(vec![20.0, 80.0], vec![10.0, 500.0], 0.0);
        assert_eq!(zero.widths, vec![44.0, 500.0]);
        assert!(zero.scrolls);

        let negative = markdown_table_column_widths(vec![20.0, 80.0], vec![10.0, 500.0], -10.0);
        assert_eq!(negative.widths, vec![44.0, 500.0]);
        assert!(negative.scrolls);
    }

    #[test]
    fn narrow_table_grows_proportionally_to_fill_available() {
        // 40 raised to 44; sum(max) = 44 + 120 + 90 = 254 <= 340.
        let result =
            markdown_table_column_widths(vec![30.0, 60.0, 50.0], vec![40.0, 120.0, 90.0], 340.0);
        assert!(!result.scrolls);
        assert_eq!(result.widths.len(), 3);
        let sum: f64 = result.widths.iter().sum();
        assert_close(sum, 340.0, 1e-6);
        assert_close(result.widths[0] / result.widths[1], 44.0 / 120.0, 1e-6);
        assert_close(result.widths[2] / result.widths[1], 90.0 / 120.0, 1e-6);
    }

    #[test]
    fn wrapping_table_fits_available_width_exactly() {
        // eff_min = [60, 80, 60] (sum = 200), eff_max = [100, 400, 100] (sum = 600).
        // available = 360 -> k = (360 - 200) / (600 - 200) = 160 / 400 = 0.4.
        // widths = [60 + 16, 80 + 128, 60 + 16] = [76, 208, 76].
        let result = markdown_table_column_widths(
            vec![60.0, 80.0, 60.0],
            vec![100.0, 400.0, 100.0],
            360.0,
        );
        assert!(!result.scrolls);
        assert_eq!(result.widths.len(), 3);
        assert_close(result.widths[0], 76.0, 1e-6);
        assert_close(result.widths[1], 208.0, 1e-6);
        assert_close(result.widths[2], 76.0, 1e-6);
        assert_close(result.widths.iter().sum(), 360.0, 1e-6);
    }

    #[test]
    fn long_url_word_is_capped_at_45_percent_so_table_wraps_without_scroll() {
        // available = 360 -> 45% cap = 162.
        // Column 1 has a 320-wide unbreakable URL; capped to 162.
        // eff_min = [60, 162, 60] (sum = 282 < 360), eff_max = [80, 320, 80] (sum = 480).
        // k = (360 - 282) / (480 - 282) = 78 / 198.
        let result = markdown_table_column_widths(
            vec![60.0, 320.0, 60.0],
            vec![80.0, 320.0, 80.0],
            360.0,
        );
        assert!(!result.scrolls);
        assert_close(result.widths.iter().sum(), 360.0, 1e-6);
        let k = 78.0 / 198.0;
        assert_close(result.widths[0], 60.0 + 20.0 * k, 1e-6);
        assert_close(result.widths[1], 162.0 + 158.0 * k, 1e-6);
        assert_close(result.widths[2], 60.0 + 20.0 * k, 1e-6);
    }

    #[test]
    fn many_columns_fall_back_to_min_widths_and_scroll() {
        // 12 columns each with min 50 -> sum(min) = 600 >= 360 -> uses min widths and scrolls.
        let mins = vec![50.0; 12];
        let maxs = vec![120.0; 12];
        let result = markdown_table_column_widths(mins.clone(), maxs, 360.0);
        assert!(result.scrolls);
        assert_eq!(result.widths, mins);
    }

    #[test]
    fn min_greater_than_max_is_clamped_to_max() {
        // Even if caller passes min > max, eff_min <= eff_max.
        // eff_max = [60, 400], eff_min = [60, 100] -> sum_min = 160 < 360 < sum_max = 460.
        // k = (360 - 160) / (460 - 160) = 200 / 300 = 2/3.
        let result = markdown_table_column_widths(vec![90.0, 100.0], vec![60.0, 400.0], 360.0);
        assert!(!result.scrolls);
        assert_close(result.widths[0], 60.0, 1e-6);
        assert_close(result.widths[1], 300.0, 1e-6);
    }

    #[test]
    fn single_very_wide_column_wraps_to_available_width() {
        // Single column with min 300, max 900, available 340 -> eff_min capped at 153 < 340 < 900.
        let result = markdown_table_column_widths(vec![300.0], vec![900.0], 340.0);
        assert!(!result.scrolls);
        assert_eq!(result.widths.len(), 1);
        assert_close(result.widths[0], 340.0, 1e-6);
    }

    /// What a flexbox row `available` wide makes of `terms` (CSS Flexbox §9.7): free space
    /// shared by `grow`, a shortfall by `shrink * basis`, no item under its `min`.
    fn flex_row(terms: &[TableColumnFlex], available: f64) -> Vec<f64> {
        let basis: f64 = terms.iter().map(|t| t.basis).sum();
        if basis <= available {
            let grow: f64 = terms.iter().map(|t| t.grow).sum();
            return terms
                .iter()
                .map(|t| t.basis + (available - basis) * t.grow / grow)
                .collect();
        }
        let mut widths: Vec<Option<f64>> = vec![None; terms.len()];
        loop {
            let frozen: f64 = widths.iter().flatten().sum();
            let live = || terms.iter().zip(&widths).filter(|(_, w)| w.is_none()).map(|(t, _)| t);
            let short = live().map(|t| t.basis).sum::<f64>() + frozen - available;
            let scaled: f64 = live().map(|t| t.shrink * t.basis).sum();
            let sized: Vec<f64> = terms
                .iter()
                .zip(&widths)
                .map(|(t, w)| match w {
                    Some(w) => *w,
                    None if scaled > 0.0 => t.basis - short * t.shrink * t.basis / scaled,
                    None => t.basis,
                })
                .collect();
            let mut froze = false;
            for ((t, w), sized) in terms.iter().zip(&mut widths).zip(&sized) {
                if w.is_none() && *sized < t.min + 1e-9 {
                    *w = Some(t.min);
                    froze = true;
                }
            }
            if !froze {
                return sized;
            }
        }
    }

    #[test]
    fn a_flexbox_row_of_the_flex_terms_lands_on_the_same_widths() {
        let tables: [(Vec<f64>, Vec<f64>, f64); 8] = [
            (vec![30.0, 60.0, 50.0], vec![40.0, 120.0, 90.0], 340.0),
            (vec![60.0, 80.0, 60.0], vec![100.0, 400.0, 100.0], 360.0),
            (vec![60.0, 320.0, 60.0], vec![80.0, 320.0, 80.0], 360.0),
            (vec![50.0; 12], vec![120.0; 12], 360.0),
            (vec![90.0, 100.0], vec![60.0, 400.0], 360.0),
            (vec![300.0], vec![900.0], 340.0),
            // A desktop reply column: a path, a number and a long note.
            (vec![410.0, 30.0, 95.0], vec![410.0, 52.0, 1240.0], 778.0),
            (vec![70.0, 70.0], vec![70.0, 70.0], 100.0),
        ];
        for (min, max, available) in tables {
            let widths = markdown_table_column_widths(min.clone(), max.clone(), available);
            let terms = markdown_table_column_flex(&min, &max, available);
            let floor: f64 = terms.iter().map(|t| t.min).sum();
            // The row is never narrower than its columns' minimums: past that the frame scrolls.
            let row = flex_row(&terms, available.max(floor));
            assert_eq!(widths.scrolls, floor >= available, "{min:?} {max:?}");
            for (flexed, expected) in row.iter().zip(&widths.widths) {
                assert_close(*flexed, *expected, 1e-6);
            }
        }
    }

    #[test]
    fn flex_terms_cap_no_word_until_the_width_is_known() {
        let terms = markdown_table_column_flex(&[320.0, 20.0], &[320.0, f64::NAN], 0.0);
        assert_eq!(terms[0].min, 320.0);
        assert_eq!(terms[0].shrink, 0.0);
        assert_eq!((terms[1].basis, terms[1].min), (44.0, 44.0));
        let capped = markdown_table_column_flex(&[320.0], &[320.0], 400.0);
        assert_close(capped[0].min, 180.0, 1e-9);
    }
}
