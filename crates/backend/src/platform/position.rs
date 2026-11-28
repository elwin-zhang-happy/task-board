//! Board position arithmetic for the move API.
//!
//! Positions are `f64` values ordered ascending inside one tenant column. New
//! cards are appended in [`POSITION_STEP`] steps; a card dropped between two
//! neighbours takes the midpoint. When the gap between neighbours falls below
//! [`MIN_POSITION_GAP`], the caller rebalances the column instead of inserting.

/// Distance between neighbouring positions in one board column.
pub const POSITION_STEP: f64 = 1024.0;

/// Smallest neighbour gap that still accepts a midpoint insert without a rebalance.
pub const MIN_POSITION_GAP: f64 = 1e-3;

/// Returns the position for a card placed between two neighbours.
///
/// `before` is the position of the card listed above the insertion slot (the
/// smaller value) and `after` the card listed below it (the larger value);
/// `None` means that side of the column is empty. An empty column starts at
/// [`POSITION_STEP`], the top and bottom extend one step past the neighbour,
/// and a slot between two cards takes the midpoint.
///
/// Returns `None` when the neighbours are not strictly ordered or are closer
/// than [`MIN_POSITION_GAP`]; the caller must rebalance the column then.
pub fn position_between(before: Option<f64>, after: Option<f64>) -> Option<f64> {
    match (before, after) {
        (None, None) => Some(POSITION_STEP),
        (Some(before), None) => Some(before + POSITION_STEP),
        (None, Some(after)) => Some(after - POSITION_STEP),
        (Some(before), Some(after)) => {
            if before.is_finite()
                && after.is_finite()
                && before < after
                && after - before >= MIN_POSITION_GAP
            {
                Some(before + (after - before) / 2.0)
            } else {
                None
            }
        }
    }
}

/// Returns the position assigned to the card at `index` during a column rebalance.
///
/// Rebalanced columns are numbered from `1` in [`POSITION_STEP`] steps, leaving
/// room above the first card.
pub fn rebalanced_position(index: usize) -> f64 {
    1.0 + POSITION_STEP * index as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_column_starts_at_one_step() {
        assert_eq!(position_between(None, None), Some(1024.0));
    }

    #[test]
    fn top_and_bottom_extend_one_step_past_the_neighbour() {
        assert_eq!(position_between(None, Some(1024.0)), Some(0.0));
        assert_eq!(position_between(Some(1024.0), None), Some(2048.0));
        // Repeated top inserts keep decreasing, so the next one still fits above.
        assert_eq!(position_between(None, Some(0.0)), Some(-1024.0));
    }

    #[test]
    fn middle_is_the_midpoint() {
        assert_eq!(position_between(Some(1024.0), Some(2048.0)), Some(1536.0));
        assert_eq!(position_between(Some(0.0), Some(1024.0)), Some(512.0));
    }

    #[test]
    fn gap_above_the_threshold_still_inserts() {
        // Adding 1e-3 to 1024 rounds the stored gap to just under 1e-3, so build
        // the neighbours from values comfortably above the threshold.
        let before = 0.0;
        let after = MIN_POSITION_GAP * 2.0;
        let position = position_between(Some(before), Some(after))
            .expect("a gap above the threshold should accept a midpoint");
        assert!(position > before && position < after);

        let before = 1024.0;
        let after = before + MIN_POSITION_GAP * 2.0;
        let position = position_between(Some(before), Some(after))
            .expect("a gap above the threshold should accept a midpoint");
        assert!(position > before && position < after);
    }

    #[test]
    fn exhausted_gap_requires_a_rebalance() {
        let before = 1024.0;
        let after = before + MIN_POSITION_GAP / 2.0;
        assert_eq!(position_between(Some(before), Some(after)), None);
        // Equal or inverted neighbours are also columns to rebalance.
        assert_eq!(position_between(Some(1024.0), Some(1024.0)), None);
        assert_eq!(position_between(Some(2048.0), Some(1024.0)), None);
    }

    #[test]
    fn non_finite_positions_require_a_rebalance() {
        assert_eq!(position_between(Some(f64::NAN), Some(1024.0)), None);
        assert_eq!(position_between(Some(1024.0), Some(f64::INFINITY)), None);
    }

    #[test]
    fn rebalanced_positions_step_by_1024_from_one() {
        assert_eq!(rebalanced_position(0), 1.0);
        assert_eq!(rebalanced_position(1), 1025.0);
        assert_eq!(rebalanced_position(2), 2049.0);
        // A rebalanced card is exactly the midpoint of its new neighbours, so a
        // retried move computes the same position and stays a no-op.
        assert_eq!(
            position_between(Some(rebalanced_position(0)), Some(rebalanced_position(2))),
            Some(rebalanced_position(1))
        );
    }
}
