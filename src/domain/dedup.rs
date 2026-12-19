//! The event keys a graph activation trigger has already consumed (spec 9.3: "For a historical event trigger,
//! store the event ID and consumption scope"; addendum 1, `DUPLICATE_EVENT`). One row per `graph|trigger|event`
//! key, dense in pages an epoch's rollback keeps until it writes them; a local numeric hash shard directory is
//! the key index. The keys are world event ids joined to the trigger that consumed them — runtime ids, never
//! interned into the shared label space (ARCHITECTURE.md "Who owns which state": the event history is the world's,
//! and a second name for it here would be a defect).

use std::sync::Arc;

/// Rows a page holds.
const PAGE: usize = 64;
/// The shards of the key directory, addressed by the low bits of a key's hash.
const SHARDS: usize = 256;

type RowPage = [Option<Arc<str>>; PAGE];

/// FNV-1a, so a key's shard never depends on the build.
fn hash(key: &str) -> u64 {
    key.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

fn shard_of(key: &str) -> usize {
    (hash(key) as usize) & (SHARDS - 1)
}

/// The event keys an activation trigger has consumed, so an event that started an instance for a trigger starts
/// no other (addendum 1: `DUPLICATE_EVENT`). Rows are dense and never removed; a copy shares every page with the
/// table it came from, and a write copies the pages map, the one page written and the one shard touched, never
/// the other rows: what an epoch's rollback restores is what the epoch found (spec 20).
#[derive(Clone, Default)]
pub(crate) struct TriggerDedup {
    /// Row -> key. Row `n` is page `n / PAGE`, slot `n % PAGE`.
    pages: Arc<Vec<Arc<RowPage>>>,
    /// Shard -> the rows whose key hashes to it, in row order. The directory is of fixed size; a write copies it
    /// and the one shard it appends to.
    shards: Arc<Vec<Arc<Vec<u32>>>>,
    count: usize,
}

impl TriggerDedup {
    pub(crate) fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn row(&self, at: u32) -> Option<&str> {
        self.pages.get(at as usize / PAGE)?.get(at as usize % PAGE)?.as_deref()
    }

    fn find(&self, key: &str) -> Option<u32> {
        self.shards.get(shard_of(key))?.iter().copied().find(|&at| self.row(at) == Some(key))
    }

    /// Whether `key` has been consumed already.
    pub(crate) fn contains(&self, key: &str) -> bool {
        self.find(key).is_some()
    }

    /// Records `key` as consumed. A key already held is left as it is: two consumptions of one event are one.
    pub(crate) fn insert(&mut self, key: String) {
        if self.contains(&key) {
            return;
        }
        let at = self.count as u32;
        let shard = shard_of(&key);
        let pages = Arc::make_mut(&mut self.pages);
        while pages.len() <= at as usize / PAGE {
            pages.push(Arc::new(std::array::from_fn(|_| None)));
        }
        Arc::make_mut(&mut pages[at as usize / PAGE])[at as usize % PAGE] = Some(Arc::from(key.as_str()));
        let shards = Arc::make_mut(&mut self.shards);
        while shards.len() < SHARDS {
            shards.push(Arc::new(Vec::new()));
        }
        Arc::make_mut(&mut shards[shard]).push(at);
        self.count += 1;
    }

    /// The keys held, in key order: the state hash spells a set of keys the same whatever order they were
    /// consumed in (spec 6: sort unordered sets by stable ID before canonical serialization).
    pub(crate) fn keys(&self) -> Vec<&str> {
        let mut keys: Vec<&str> = (0..self.count as u32).filter_map(|at| self.row(at)).collect();
        keys.sort_unstable();
        keys
    }

    /// The table a checkpoint's list of keys restores (spec 27.1: input deduplication receipts).
    pub(crate) fn from_keys(keys: impl IntoIterator<Item = String>) -> Self {
        let mut table = Self::default();
        for key in keys {
            table.insert(key);
        }
        table
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: usize) -> String {
        format!("example:theft|example:on_theft|world:1:event:{n}")
    }

    #[test]
    fn a_key_is_held_once_it_is_consumed() {
        let mut table = TriggerDedup::default();
        assert!(table.is_empty());
        assert!(!table.contains(&key(7)));
        table.insert(key(7));
        assert!(table.contains(&key(7)));
        assert_eq!(table.count, 1);
        // The same key twice is still one row: the value never differs.
        table.insert(key(7));
        assert_eq!(table.count, 1);
    }

    #[test]
    fn keys_that_hash_to_one_shard_are_told_apart() {
        // The keys of one graph and trigger differ only in the event number; a shard that holds both must still
        // answer each by its own key.
        let mut table = TriggerDedup::default();
        for n in 0..300 {
            table.insert(key(n));
        }
        for n in 0..300 {
            assert!(table.contains(&key(n)), "event {n} is consumed");
        }
        assert!(!table.contains(&key(300)));
        assert!(!table.contains("example:theft|example:other|world:1:event:7"));
    }

    #[test]
    fn a_copy_keeps_what_it_saw() {
        // What an epoch's rollback restores: a copy shares every page, and a write in either leaves the other
        // alone (spec 20: "restart the uncommitted evaluation at a new frontier").
        let mut table = TriggerDedup::default();
        for n in 0..200 {
            table.insert(key(n));
        }
        let mut copy = table.clone();
        copy.insert(key(500));
        assert!(copy.contains(&key(500)));
        assert!(!table.contains(&key(500)), "the original holds only what it saw");
        table.insert(key(501));
        assert!(!copy.contains(&key(501)), "the copy holds only what it saw");
        assert_eq!(table.count, 201);
        assert_eq!(copy.count, 201);
    }

    #[test]
    fn keys_are_in_key_order_whatever_order_they_came_in() {
        let mut table = TriggerDedup::default();
        for n in [9, 57, 10, 2] {
            table.insert(key(n));
        }
        // Lexicographic, as a BTreeMap of strings orders them: `event:10` sorts before `event:2`.
        assert_eq!(
            table.keys(),
            vec![key(10), key(2), key(57), key(9)]
        );
    }

    #[test]
    fn keys_round_trip_through_a_checkpoint() {
        let mut table = TriggerDedup::default();
        for n in 0..130 {
            table.insert(key(n));
        }
        let held: Vec<String> = table.keys().into_iter().map(str::to_string).collect();
        let restored = TriggerDedup::from_keys(held);
        assert_eq!(restored.keys(), table.keys());
        assert_eq!(restored.count, table.count);
    }
}
