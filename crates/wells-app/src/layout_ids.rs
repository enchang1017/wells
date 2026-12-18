//! Collision-free pane, tab, and Space id allocation across concurrent layout clients (ADR-0030).
//!
//! Each client owns a random tag stored in the high bits of every id it allocates; the low
//! 32 bits are a per-client counter. Tag `0` is the legacy single-client namespace, so every
//! id written before shared layouts existed stays valid and keeps its meaning.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

const TAG_SHIFT: u32 = 32;
const COUNTER_MASK: u64 = 0xFFFF_FFFF;

/// Largest client tag; keeps composed ids below 2^52 so they stay exact in JSON numbers.
pub const MAX_CLIENT_TAG: u32 = 0x000F_FFFF;

/// Builds an id from a client `tag` and a per-client `counter`.
pub fn compose_id(tag: u32, counter: u64) -> u64 {
    if tag == 0 {
        counter
    } else {
        (u64::from(tag.min(MAX_CLIENT_TAG)) << TAG_SHIFT) | (counter & COUNTER_MASK)
    }
}

/// Returns the counter part of `id` when it belongs to `tag`'s namespace.
pub fn own_counter(tag: u32, id: u64) -> Option<u64> {
    if id >> TAG_SHIFT == u64::from(tag) {
        Some(id & COUNTER_MASK)
    } else {
        None
    }
}

/// Returns the counter that must follow `id` when it belongs to `tag`'s namespace.
pub fn counter_after(tag: u32, id: u64) -> Option<u64> {
    own_counter(tag, id).map(|counter| counter.saturating_add(1))
}

/// Picks a random non-zero client tag for this process.
pub fn random_client_tag() -> u32 {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    hasher.write_u128(nanos);
    let tag = (hasher.finish() as u32) & MAX_CLIENT_TAG;
    tag.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{PaneId, SplitAxis, WorkspaceLayout};
    use crate::shared_layout::{SharedLayout, apply_shared};

    #[test]
    fn tagged_layouts_allocate_disjoint_ids_and_keep_legacy_ids() {
        let mut a = WorkspaceLayout::default();
        a.set_id_tag(1);
        let mut b = a.clone();
        b.set_id_tag(2);
        assert_eq!(a.focused_pane_id(), PaneId(1), "legacy pane id kept");

        let pane_a = a.split_focused(SplitAxis::Horizontal);
        let pane_b = b.split_focused(SplitAxis::Horizontal);
        assert_ne!(pane_a, pane_b);
        let (tab_a, _) = a.new_tab(None);
        let (tab_b, _) = b.new_tab(None);
        assert_ne!(tab_a, tab_b);
        let space_a = a.create_space("", None, None).0.id.clone();
        let space_b = b.create_space("", None, None).0.id.clone();
        assert_ne!(space_a, space_b);

        apply_shared(&mut a, &SharedLayout::from_layout(&b));
        let next = a.split_focused(SplitAxis::Vertical);
        assert_eq!(own_counter(1, next.0).map(|c| c > 0), Some(true));
        assert!(!b.all_pane_ids().contains(&next));
    }

    #[test]
    fn legacy_tag_zero_keeps_plain_counters() {
        assert_eq!(compose_id(0, 7), 7);
        assert_eq!(own_counter(0, 7), Some(7));
        assert_eq!(counter_after(0, 7), Some(8));
    }

    #[test]
    fn tagged_ids_live_in_disjoint_namespaces() {
        let a = compose_id(3, 1);
        let b = compose_id(4, 1);
        assert_ne!(a, b);
        assert_eq!(own_counter(3, a), Some(1));
        assert_eq!(own_counter(4, a), None);
        assert_eq!(own_counter(0, a), None);
        assert_eq!(own_counter(3, 5), None);
        assert!(compose_id(MAX_CLIENT_TAG, COUNTER_MASK) < (1u64 << 52));
    }

    #[test]
    fn random_tags_are_non_zero_and_bounded() {
        for _ in 0..64 {
            let tag = random_client_tag();
            assert!((1..=MAX_CLIENT_TAG).contains(&tag));
        }
    }
}
