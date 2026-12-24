//! Cutting the excerpts down to what the answer model can read.

use super::{PromptExcerpt, PromptNoteItem};

/// Drops a quarter of the excerpts: those that no note asked for first, then the weakest of the
/// notes that have the most. False when there is nothing left to drop.
pub(super) fn drop_weakest(
    relevant: &mut Vec<PromptExcerpt>,
    items: &mut [PromptNoteItem],
    uncovered: &mut Vec<String>,
) -> bool {
    let total = relevant.len() + uncovered.len();
    if total == 0 {
        return false;
    }
    // Not one by one: each try can be a request to a server.
    let left = total - total.div_ceil(4);
    uncovered.truncate(left.saturating_sub(relevant.len()));
    while relevant.len() > left {
        let most = items.iter_mut().max_by_key(|item| item.excerpt_refs.len());
        if most.and_then(|item| item.excerpt_refs.pop()).is_none() {
            relevant.truncate(left);
        }
        relevant.retain(|excerpt| {
            let asked = |item: &PromptNoteItem| item.excerpt_refs.contains(&excerpt.id);
            items.iter().any(asked)
        });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_no_note_asked_for_goes_first_and_every_note_keeps_its_best() {
        let id = |n: usize| format!("E{n}");
        let mut relevant: Vec<PromptExcerpt> = (1..=5)
            .map(|n| PromptExcerpt {
                id: id(n),
                text: String::new(),
            })
            .collect();
        let mut items = [vec![1, 2, 3], vec![4, 1, 5]].map(|refs| PromptNoteItem {
            id: 1,
            scribble: String::new(),
            excerpt_refs: refs.into_iter().map(id).collect(),
            previous_enhanced: None,
        });
        let mut uncovered = vec![String::new(); 3];
        assert!(drop_weakest(&mut relevant, &mut items, &mut uncovered));
        assert_eq!((relevant.len(), uncovered.len()), (5, 1));
        assert!(drop_weakest(&mut relevant, &mut items, &mut uncovered));
        assert_eq!((relevant.len(), uncovered.len()), (4, 0));
        assert!(drop_weakest(&mut relevant, &mut items, &mut uncovered));
        assert!(drop_weakest(&mut relevant, &mut items, &mut uncovered));
        let left: Vec<&str> = relevant.iter().map(|excerpt| &*excerpt.id).collect();
        assert_eq!(left, ["E1", "E4"]);
        while drop_weakest(&mut relevant, &mut items, &mut uncovered) {}
        assert!(relevant.is_empty() && items.iter().all(|item| item.excerpt_refs.is_empty()));
    }
}
