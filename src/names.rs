//! The names OMEN's rows are written in: the shared label space, and a copy of its texts that is read without a lock.
//!
//! A row holds a [`Label`] wherever the record it is written from holds the text of a name (an instance, a node, a
//! role, an entity, a gate, an event type). The space may be the composition's own, shared with the other engines
//! ([`nexus::Labels`]); reading a name from it takes a lock, and a lock may not be held across a question to the world
//! or to a decision point (either may take it). So the domain keeps the texts it has been given labels for beside the
//! space: a label is a position in that list, and reading a name is an index.
//!
//! Text is needed only at an edge: a question to the world (the provider contract is text), a reason code, a journal
//! record, a checkpoint, an explanation.

use nexus::{Label, Labels};
use std::cmp::Ordering;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(crate) struct Names {
    labels: Labels,
    /// Domain-local coverage of global event labels. The value is the first
    /// instance row created after the last delivery. Never shared on the wire.
    pub(crate) seen_through: Arc<nexus::KeyMap<Label, u32>>,
    /// The text of every label up to the last one this domain was given, by label, in blocks: a copy of the names
    /// shares every block, and a new name copies only the last.
    local: Vec<Arc<Vec<Arc<str>>>>,
    len: usize,
}

const BLOCK: usize = 1024;

impl Default for Names {
    fn default() -> Self {
        Names::new(Labels::default())
    }
}

impl Names {
    pub fn new(labels: Labels) -> Names {
        let mut names = Names { labels, seen_through: Default::default(), local: Vec::new(), len: 0 };
        names.sync();
        names
    }

    pub fn labels(&self) -> &Labels {
        &self.labels
    }

    /// Copies the texts of the labels given since the last copy. Labels are only ever added.
    pub fn sync(&mut self) {
        let space = self.labels.read();
        for i in self.len..space.len() {
            let Some(name) = space.get(Label::from_index(i)) else { break };
            if i % BLOCK == 0 {
                self.local.push(Arc::new(Vec::with_capacity(BLOCK)));
            }
            Arc::make_mut(self.local.last_mut().expect("a block was just made")).push(name.clone());
            self.len += 1;
        }
    }

    /// The label of `name`, given now if it had none.
    pub fn intern(&mut self, name: &str) -> Label {
        let label = self.labels.intern(name);
        if label.index() >= self.len {
            self.sync();
        }
        label
    }

    /// The label of `name` when this domain holds its text. Adds nothing: a name no row was ever written with is in
    /// no row.
    pub fn find(&self, name: &str) -> Option<Label> {
        self.labels.find(name).filter(|l| l.index() < self.len)
    }

    /// The text of `label`; empty for [`Label::NONE`].
    pub fn name(&self, label: Label) -> &str {
        self.local.get(label.index() / BLOCK).and_then(|block| block.get(label.index() % BLOCK)).map_or("", |n| n)
    }

    pub fn text(&self, label: Label) -> String {
        self.name(label).to_string()
    }

    /// The text of `label`, or none for [`Label::NONE`].
    pub fn opt_text(&self, label: Label) -> Option<String> {
        label.some().map(|l| self.text(l))
    }

    /// Canonical order: the order of the text (spec 6, 27).
    pub fn cmp(&self, a: Label, b: Label) -> Ordering {
        self.name(a).cmp(self.name(b))
    }

    pub fn texts<'a>(&'a self, labels: impl IntoIterator<Item = &'a Label>) -> Vec<String> {
        labels.into_iter().map(|l| self.text(*l)).collect()
    }

    pub fn intern_all<'a>(&mut self, names: impl IntoIterator<Item = &'a String>) -> Vec<Label> {
        names.into_iter().map(|n| self.intern(n)).collect()
    }
}

/// A short table keyed by label: the rows in the order of their keys' numbers, found by a binary search of numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LabelMap<T>(Vec<(Label, T)>);

impl<T> Default for LabelMap<T> {
    fn default() -> Self {
        LabelMap(Vec::new())
    }
}

impl<T> LabelMap<T> {
    pub fn new() -> Self {
        LabelMap(Vec::new())
    }

    fn at(&self, key: Label) -> std::result::Result<usize, usize> {
        // Nearly every table here has a handful of rows: a scan of numbers beats a search until there are many.
        if self.0.len() <= 8 {
            for (i, (k, _)) in self.0.iter().enumerate() {
                if *k >= key {
                    return if *k == key { Ok(i) } else { Err(i) };
                }
            }
            return Err(self.0.len());
        }
        self.0.binary_search_by_key(&key, |e| e.0)
    }

    pub fn get(&self, key: Label) -> Option<&T> {
        self.at(key).ok().map(|i| &self.0[i].1)
    }

    pub fn get_mut(&mut self, key: Label) -> Option<&mut T> {
        self.at(key).ok().map(|i| &mut self.0[i].1)
    }

    pub fn contains(&self, key: Label) -> bool {
        self.at(key).is_ok()
    }

    pub fn insert(&mut self, key: Label, value: T) -> Option<T> {
        match self.at(key) {
            Ok(i) => Some(std::mem::replace(&mut self.0[i].1, value)),
            Err(i) => {
                self.0.insert(i, (key, value));
                None
            }
        }
    }

    pub fn remove(&mut self, key: Label) -> Option<T> {
        self.at(key).ok().map(|i| self.0.remove(i).1)
    }

    pub fn entry(&mut self, key: Label, make: impl FnOnce() -> T) -> &mut T {
        let i = match self.at(key) {
            Ok(i) => i,
            Err(i) => {
                self.0.insert(i, (key, make()));
                i
            }
        };
        &mut self.0[i].1
    }

    pub fn iter(&self) -> impl Iterator<Item = (Label, &T)> {
        self.0.iter().map(|(k, v)| (*k, v))
    }

    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.0.iter().map(|(_, v)| v)
    }

    pub fn keys(&self) -> impl Iterator<Item = Label> + '_ {
        self.0.iter().map(|(k, _)| *k)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<T> FromIterator<(Label, T)> for LabelMap<T> {
    fn from_iter<I: IntoIterator<Item = (Label, T)>>(iter: I) -> Self {
        let mut rows: Vec<(Label, T)> = iter.into_iter().collect();
        rows.sort_by_key(|e| e.0);
        rows.dedup_by_key(|e| e.0);
        LabelMap(rows)
    }
}

/// A short set of labels, in the order of their numbers.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct LabelSet(Vec<Label>);

impl LabelSet {
    pub fn contains(&self, label: Label) -> bool {
        if self.0.len() <= 8 {
            return self.0.contains(&label);
        }
        self.0.binary_search(&label).is_ok()
    }

    /// Whether the label was added: false when it was there.
    pub fn insert(&mut self, label: Label) -> bool {
        match self.0.binary_search(&label) {
            Ok(_) => false,
            Err(i) => {
                self.0.insert(i, label);
                true
            }
        }
    }

    pub fn remove(&mut self, label: Label) -> bool {
        match self.0.binary_search(&label) {
            Ok(i) => {
                self.0.remove(i);
                true
            }
            Err(_) => false,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = Label> + '_ {
        self.0.iter().copied()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn as_slice(&self) -> &[Label] {
        &self.0
    }
}

impl FromIterator<Label> for LabelSet {
    fn from_iter<I: IntoIterator<Item = Label>>(iter: I) -> Self {
        let mut rows: Vec<Label> = iter.into_iter().collect();
        rows.sort_unstable();
        rows.dedup();
        LabelSet(rows)
    }
}
