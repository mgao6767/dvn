//! Share one allowance between the caches of a key lookup.
//! Reclaim space only between revisions.
use std::{collections::HashMap, hash::Hash};

pub(super) struct Budget {
    room: usize,
    full: bool,
    revision: u64,
}

impl Budget {
    pub fn new(room: usize) -> Self {
        Self {
            room,
            full: false,
            revision: 0,
        }
    }

    /// A failed insertion asks for one sweep before the next table.
    pub fn advance(&mut self) -> bool {
        self.revision = self.revision.saturating_add(1);
        std::mem::take(&mut self.full)
    }
}

struct Saved<V> {
    value: V,
    used: u64,
}

pub(super) struct Cache<K, V> {
    entries: HashMap<K, Saved<V>>,
    extra: fn(&K) -> usize,
}

impl<K: Eq + Hash, V: Copy> Cache<K, V> {
    pub fn new(extra: fn(&K) -> usize) -> Self {
        Self {
            entries: HashMap::new(),
            extra,
        }
    }

    /// Allow for the control byte and spare capacity after the table
    /// doubles. The variable part of a key is charged separately.
    const ENTRY: usize = (size_of::<(K, Saved<V>)>() + 1) * 5 / 2;

    pub fn available(&self, budget: &Budget) -> bool {
        !self.entries.is_empty() || budget.room >= Self::ENTRY
    }

    pub fn get(&mut self, key: &K, budget: &Budget) -> Option<V> {
        let saved = self.entries.get_mut(key)?;
        saved.used = budget.revision;
        Some(saved.value)
    }

    pub fn insert(&mut self, key: K, value: V, budget: &mut Budget) -> bool {
        let Some(room) = budget.room.checked_sub(Self::ENTRY + (self.extra)(&key)) else {
            budget.full = true;
            return false;
        };
        budget.room = room;
        let used = budget.revision;
        let previous = self.entries.insert(key, Saved { value, used });
        debug_assert!(previous.is_none());
        true
    }

    /// Keep both sides of an alternating layout. Every use of a crossing
    /// row also touches its starting block and that block's layout.
    pub fn expire(&mut self, budget: &mut Budget) {
        let since = budget.revision.saturating_sub(2);
        self.entries.retain(|key, saved| {
            if saved.used >= since {
                return true;
            }
            budget.room += Self::ENTRY + (self.extra)(key);
            false
        });
        if self.entries.len() < self.entries.capacity() / 4 {
            self.entries.shrink_to_fit();
        }
    }
}
