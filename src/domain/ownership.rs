//! Exclusion ownership and input idempotence (spec 15 and 16).
use super::StoredInputReceipt;
use nexus::{KeyMap, Label, Labels};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Debug)]
struct Owner {
    key: Label,
    occurrence: Label,
    display: OnceLock<(String, String)>,
}

impl Owner {
    fn text(&self, names: &Labels) -> &(String, String) {
        self.display.get_or_init(|| {
            let space = names.read();
            (space.name(self.key).to_string(), space.name(self.occurrence).to_string())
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
        let (key, occurrence) = self.names.write(|space| (space.intern(key), space.intern(occurrence)));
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
        if self.names.find(occurrence) != Some(self.rows[at].occurrence) {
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

// Sparse pages indexed by the command label. Cloning a branch shares
// committed receipts. Replacing a queued receipt detaches only its page.
const WIDTH: usize = 64;
type Page = [Option<Arc<StoredInputReceipt>>; WIDTH];

#[derive(Clone)]
pub(super) struct InputReceipts {
    names: Labels,
    pages: Arc<Vec<Option<Arc<Page>>>>,
}

impl InputReceipts {
    pub(super) fn load(names: Labels, rows: impl IntoIterator<Item = (String, StoredInputReceipt)>) -> Self {
        let mut receipts = Self {
            names,
            pages: Default::default(),
        };
        for (id, receipt) in rows {
            receipts.insert(&id, receipt);
        }
        receipts
    }

    pub(super) fn get(&self, id: &str) -> Option<&StoredInputReceipt> {
        let n = self.names.find(id)?.index();
        self.pages.get(n / WIDTH)?.as_ref()?[n % WIDTH].as_deref()
    }

    pub(super) fn insert(&mut self, id: &str, receipt: StoredInputReceipt) {
        let n = self.names.intern(id).index();
        let pages = Arc::make_mut(&mut self.pages);
        if n / WIDTH >= pages.len() {
            pages.resize_with(n / WIDTH + 1, || None);
        }
        let page = pages[n / WIDTH].get_or_insert_with(|| Arc::new(std::array::from_fn(|_| None)));
        Arc::make_mut(page)[n % WIDTH] = Some(Arc::new(receipt));
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (String, &StoredInputReceipt)> {
        self.pages
            .iter()
            .enumerate()
            .filter_map(|(p, page)| page.as_ref().map(|page| (p, page)))
            .flat_map(move |(p, page)| {
                page.iter().enumerate().filter_map(move |(i, item)| {
                    let receipt = item.as_deref()?;
                    let id = self.names.read().name(Label::from_index(p * WIDTH + i)).to_owned();
                    Some((id, receipt))
                })
            })
    }
}
