//! Selection and split panes refer to keys, so only the order needs to change.

/// Move a tab to the target's index. Ignore stale drops and moves onto the same tab.
pub fn reorder<T: Eq>(tabs: &mut [T], key: &T, target: &T) -> bool {
    let Some(from) = tabs.iter().position(|tab| tab == key) else {
        return false;
    };
    let Some(to) = tabs.iter().position(|tab| tab == target) else {
        return false;
    };
    if from < to {
        tabs[from..=to].rotate_left(1);
    } else if from > to {
        tabs[to..=from].rotate_right(1);
    }
    from != to
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_key_follows_moves_in_both_directions() {
        let mut tabs = ['a', 'b', 'c', 'd'];
        let selected = tabs[1];
        assert!(reorder(&mut tabs, &selected, &'d'));
        assert_eq!(tabs, ['a', 'c', 'd', selected]);
        assert!(reorder(&mut tabs, &selected, &'a'));
        assert_eq!(tabs, [selected, 'a', 'c', 'd']);
        assert!(reorder(&mut tabs, &'d', &selected));
        assert_eq!(tabs, ['d', selected, 'a', 'c']);
    }

    #[test]
    fn stale_or_identical_targets_are_inert() {
        let mut tabs = [1, 2];
        assert!(!reorder(&mut tabs, &1, &1));
        assert!(!reorder(&mut tabs, &3, &1));
        assert!(!reorder(&mut tabs, &1, &3));
        assert_eq!(tabs, [1, 2]);
        assert!(!reorder(&mut [], &1, &2));
    }
}
