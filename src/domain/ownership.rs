//! Exclusion ownership and input idempotence (spec 15 and 16).
use super::StoredInputReceipt;
use crate::table::OccurrenceId;
use nexus::{KeyMap, Label, Labels};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Debug)]
struct Owner {
    key: Label,
    occurrence: OccurrenceId,
    display: OnceLock<(String, String)>,
}

impl Owner {
    fn text(&self, names: &Labels) -> &(String, String) {
        self.display.get_or_init(|| {
            let space = names.read();
            (space.name(self.key).to_string(), self.occurrence.text())
        })
    }
}

/// The live exclusion set. Removing a key moves only the last row. Checkpoint
/// and public inspection order depend on the names, never on row order.
#[derive(Clone, Debug)]
pub struct Reservations {
    names: Labels,
    rows: Arc<Vec<Owner>>,
    index: Arc<KeyMap<Label, usize>>,
}

impl Reservations {
    pub(super) fn load(names: Labels, entries: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut table = Self {
            names,
            rows: Default::default(),
            index: Default::default(),
        };
        for (key, owner) in entries {
            table.insert(key, owner);
        }
        table
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub(crate) fn held(&self, key: Label) -> bool {
        self.index.contains_key(&key)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        !self.is_empty() && self.names.find(key).is_some_and(|k| self.held(k))
    }

    pub fn get(&self, key: &str) -> Option<&String> {
        let at = *self.index.get(&self.names.find(key)?)?;
        Some(&self.rows[at].text(&self.names).1)
    }

    pub(super) fn reserve(&mut self, key: &str, occurrence: &str) {
        let key = self.names.intern(key);
        let occurrence = OccurrenceId::parse(occurrence);
        let rows = Arc::make_mut(&mut self.rows);
        let row = Owner {
            key,
            occurrence,
            display: OnceLock::new(),
        };
        if let Some(&at) = self.index.get(&key) {
            rows[at] = row;
        } else {
            Arc::make_mut(&mut self.index).insert(key, rows.len());
            rows.push(row);
        }
    }

    pub fn insert(&mut self, key: String, occurrence: String) {
        self.reserve(&key, &occurrence);
    }

    pub(super) fn release(&mut self, key: &str, occurrence: &str) {
        let Some(k) = self.names.find(key) else { return };
        let Some(&at) = self.index.get(&k) else { return };
        if OccurrenceId::parse(occurrence) != self.rows[at].occurrence {
            return;
        }
        let rows = Arc::make_mut(&mut self.rows);
        let index = Arc::make_mut(&mut self.index);
        index.remove(&k);
        rows.swap_remove(at);
        if let Some(moved) = rows.get(at) {
            index.insert(moved.key, at);
        }
    }

    pub fn iter(&self) -> std::vec::IntoIter<(&String, &String)> {
        let mut items: Vec<_> = self
            .rows
            .iter()
            .map(|r| {
                let (key, owner) = r.text(&self.names);
                (key, owner)
            })
            .collect();
        items.sort_unstable_by_key(|(k, _)| *k);
        items.into_iter()
    }

    pub fn values(&self) -> impl Iterator<Item = &String> {
        self.iter().map(|(_, v)| v)
    }
}

impl std::ops::Index<&str> for Reservations {
    type Output = String;
    fn index(&self, key: &str) -> &String {
        self.get(key).expect("unreserved exclusion key")
    }
}

impl PartialEq for Reservations {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}
impl Eq for Reservations {}

// Gateway command ids are opaque input, not vocabulary. A shard owns a
// dense row vector and a separate index. Epoch rollback shares all unaffected
// shards. The checkpoint projection supplies canonical order.
#[derive(Clone, Default)]
struct ReceiptShard {
    index: std::collections::HashMap<Arc<str>, usize>,
    rows: Vec<Arc<StoredInputReceipt>>,
}

#[derive(Clone)]
pub(super) struct InputReceipts {
    hash: std::collections::hash_map::RandomState,
    shards: Arc<[Option<Arc<ReceiptShard>>; 256]>,
}

impl InputReceipts {
    pub(super) fn load(_names: Labels, rows: impl IntoIterator<Item = (String, StoredInputReceipt)>) -> Self {
        let mut receipts = Self { hash: Default::default(), shards: Arc::new(std::array::from_fn(|_| None)) };
        for (id, receipt) in rows { receipts.insert(&id, receipt); }
        receipts
    }

    fn bucket(&self, id: &str) -> usize {
        use std::hash::BuildHasher;
        self.hash.hash_one(id) as usize & 255
    }

    pub(super) fn get(&self, id: &str) -> Option<&StoredInputReceipt> {
        let shard = self.shards[self.bucket(id)].as_ref()?;
        Some(&shard.rows[*shard.index.get(id)?])
    }

    pub(super) fn insert(&mut self, id: &str, receipt: StoredInputReceipt) {
        let n = self.bucket(id);
        let shard = Arc::make_mut(Arc::make_mut(&mut self.shards)[n].get_or_insert_with(Default::default));
        if let Some(&row) = shard.index.get(id) {
            shard.rows[row] = Arc::new(receipt);
        } else {
            shard.index.insert(id.into(), shard.rows.len());
            shard.rows.push(Arc::new(receipt));
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (String, &StoredInputReceipt)> {
        self.shards.iter().flatten().flat_map(|shard| {
            shard.index.iter().map(|(id, &at)| (id.to_string(), shard.rows[at].as_ref()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Receipt, Status};

    #[test]
    fn input_retries_and_exclusion_owners_are_local_to_the_branch() {
        let names = Labels::default();
        let mut held = Reservations::load(names.clone(), []);
        held.reserve("gate", "occurrence:42");
        let previous = held.clone();
        held.release("gate", "occurrence:042");
        assert_eq!(held.get("gate").unwrap(), "occurrence:42");
        held.release("gate", "occurrence:42");
        assert!(held.is_empty());
        assert_eq!(previous.get("gate").unwrap(), "occurrence:42");
        assert!(names.find("occurrence:42").is_none());

        let mut receipts = InputReceipts::load(names.clone(), []);
        let item = |hash: &str| StoredInputReceipt {
            payload_hash: hash.into(),
            receipt: Receipt::new("unknown:command", Status::Completed),
        };
        receipts.insert("unknown:command", item("before"));
        let parent = receipts.clone();
        receipts.insert("unknown:command", item("after"));
        assert_eq!(parent.get("unknown:command").unwrap().payload_hash, "before");
        assert_eq!(receipts.get("unknown:command").unwrap().payload_hash, "after");
        assert_eq!(receipts.iter().count(), 1);
        assert!(names.find("unknown:command").is_none());
    }
}
