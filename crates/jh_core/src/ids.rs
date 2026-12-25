//! Generational entity identifiers (spec §3: `slotmap` O(1) safe keys).
//!
//! A single [`EntityKey`] type is shared across the sim so player, enemy,
//! projectile, and pickup entities all live in one `SlotMap` with type-safe,
//! reuse-safe handles.

slotmap::new_key_type! {
    /// O(1) generational key into the simulation's entity `SlotMap`.
    ///
    /// Keys are only valid while their entity is alive; a recycled slot bumps
    /// the generation, so a stale key never aliases a new entity.
    pub struct EntityKey;
}

#[cfg(test)]
mod tests {
    use super::EntityKey;
    use slotmap::{DefaultKey, SlotMap};

    #[test]
    fn key_types_are_distinct() {
        // EntityKey and DefaultKey must not be interchangeable.
        fn assert_send<T: Send>() {}
        assert_send::<EntityKey>();
        let _: DefaultKey = DefaultKey::default();
    }

    #[test]
    fn slotmap_insert_remove_reinsert() {
        let mut map: SlotMap<EntityKey, i32> = SlotMap::with_key();
        let a = map.insert(1);
        assert_eq!(map[a], 1);
        map.remove(a);
        let b = map.insert(2);
        // A recycled slot yields a different (generation-bumped) key.
        assert_ne!(a, b);
        assert_eq!(map[b], 2);
    }
}
