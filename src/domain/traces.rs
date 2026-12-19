//! The selection explanations a domain retains for `explain_selection` (spec 24.2) until the retained-trace
//! limit expires the oldest (spec 23: "Record truncation when a diagnostic budget limits alternatives"; spec 28:
//! "retained trace size"). One row per occurrence, addressed by the occurrence's number — an id the domain itself
//! allocates, so it is a numeric key, never a shared label (ARCHITECTURE.md: occurrences are OMEN's own state).
//! Rows sit in pages an epoch's rollback keeps until it writes them, and the expiry queue is the rows in age
//! order, so expiring the oldest pops and nothing is sorted.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use super::{id_number, SelectionExplanation};

/// Rows a page holds.
const PAGE: u64 = 64;

type TracePage = [Option<Arc<TraceRow>>; PAGE as usize];

#[derive(Clone)]
struct TraceRow {
    id: String,
    trace: SelectionExplanation,
}

/// The address an id's row sits at: its number for an id the domain allocated, a synthetic one for an opaque id
/// a hand-written checkpoint can bring. An address is one row's, never a shared label.
fn allocated(id: &str) -> Option<u64> {
    let n = id.strip_prefix("occurrence:")?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) || (n.len() > 1 && n.starts_with('0')) {
        return None;
    }
    n.parse().ok().filter(|&v| v <= u64::MAX / 2)
}

/// The retained selection explanations, keyed by occurrence number in shared pages, with the retained rows in
/// age order as the expiry queue. A copy shares every page and the queue with the table it came from, and a write
/// copies the pages map, the one page written and the queue — never another row: what an epoch's rollback
/// restores is what the epoch found (spec 20).
#[derive(Clone, Default)]
pub(crate) struct SelectionTraces {
    /// Address -> row. An occurrence's number is its address; an opaque id takes a synthetic one from the top
    /// down.
    pages: Arc<BTreeMap<u64, Arc<TracePage>>>,
    /// Opaque id -> its synthetic address.
    external: Arc<HashMap<String, u64>>,
    /// The retained rows in age order: `(id number, id)`, ascending. The oldest is first, and an id that ties on
    /// its number is ordered by its text, as the ids were before.
    expiry: Arc<BTreeSet<(u64, Arc<str>)>>,
    count: usize,
}

impl SelectionTraces {
    pub(crate) fn len(&self) -> usize {
        self.count
    }

    fn address_of(&self, id: &str) -> Option<u64> {
        allocated(id).or_else(|| self.external.get(id).copied())
    }

    fn row_at(&self, at: u64) -> Option<&TraceRow> {
        self.pages.get(&(at / PAGE))?.get((at % PAGE) as usize)?.as_deref()
    }

    fn place(&mut self, at: u64, row: Arc<TraceRow>) {
        let pages = Arc::make_mut(&mut self.pages);
        let page = Arc::make_mut(pages.entry(at / PAGE).or_insert_with(|| Arc::new(std::array::from_fn(|_| None))));
        page[(at % PAGE) as usize] = Some(row);
    }

    fn take_row(&mut self, at: u64) -> Option<Arc<TraceRow>> {
        let pages = Arc::make_mut(&mut self.pages);
        let page = Arc::make_mut(pages.get_mut(&(at / PAGE))?);
        page[(at % PAGE) as usize].take()
    }

    /// The explanation of `occurrence_id`, when it is still retained.
    pub(crate) fn get(&self, occurrence_id: &str) -> Option<&SelectionExplanation> {
        let at = self.address_of(occurrence_id)?;
        let row = self.row_at(at)?;
        (row.id == occurrence_id).then(|| &row.trace)
    }

    /// Keeps the explanation of a selection (spec 23: "Record condition results, assignment alternatives, score
    /// components"). An occurrence selected again — which a domain does not do, and a checkpoint can — replaces
    /// the row where it sits: its age is its id's and does not move.
    pub(crate) fn insert(&mut self, id: String, trace: SelectionExplanation) {
        let number = id_number(&id);
        if let Some(at) = self.address_of(&id).filter(|&at| self.row_at(at).is_some_and(|r| r.id == id)) {
            self.place(at, Arc::new(TraceRow { id, trace }));
            return;
        }
        let at = match allocated(&id) {
            Some(at) => at,
            None => {
                let external = Arc::make_mut(&mut self.external);
                let at = u64::MAX - external.len() as u64;
                external.insert(id.clone(), at);
                at
            }
        };
        self.place(at, Arc::new(TraceRow { id: id.clone(), trace }));
        Arc::make_mut(&mut self.expiry).insert((number, Arc::from(id.as_str())));
        self.count += 1;
    }

    /// Expires the oldest rows past `keep` and says how many it took: what was expired is counted by the caller
    /// and reported, never fabricated (spec 23, 28).
    pub(crate) fn expire(&mut self, keep: usize) -> usize {
        let mut expired = 0;
        while self.count > keep {
            let Some((_, id)) = Arc::make_mut(&mut self.expiry).pop_first() else { break };
            let Some(at) = self.address_of(&id) else { continue };
            if self.take_row(at).is_some() {
                self.count -= 1;
                expired += 1;
            }
        }
        expired
    }

    /// The occurrences whose explanation is still retained, oldest first.
    pub(crate) fn age_order_ids(&self) -> Vec<String> {
        self.expiry.iter().map(|(_, id)| id.to_string()).collect()
    }

    /// Every retained explanation with its occurrence id, in age order: what a checkpoint's traces carry (spec
    /// 27.1; addendum 1 section 9).
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &SelectionExplanation)> + '_ {
        self.expiry.iter().filter_map(|(_, id)| {
            let row = self.row_at(self.address_of(id)?)?;
            Some((row.id.as_str(), &row.trace))
        })
    }

    /// The table a checkpoint's traces restore.
    pub(crate) fn from_entries(entries: impl IntoIterator<Item = (String, SelectionExplanation)>) -> Self {
        let mut table = Self::default();
        for (id, trace) in entries {
            table.insert(id, trace);
        }
        table
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace(node: &str) -> SelectionExplanation {
        SelectionExplanation {
            occurrence_id: String::new(),
            node_id: node.into(),
            score: 0,
            alternatives_evaluated: 0,
            ranking: Vec::new(),
            reserved: Vec::new(),
            budget_used: 0,
            deferred_reasons: Default::default(),
            roles: Vec::new(),
            budgets: Vec::new(),
        }
    }

    #[test]
    fn a_selections_explanation_is_kept_and_read_back() {
        let mut table = SelectionTraces::default();
        assert_eq!(table.len(), 0);
        table.insert("occurrence:7".into(), trace("t:reveal"));
        assert_eq!(table.get("occurrence:7").map(|t| t.node_id.as_str()), Some("t:reveal"));
        assert!(table.get("occurrence:8").is_none());
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn an_occurrence_selected_again_replaces_its_row_where_it_sits() {
        let mut table = SelectionTraces::default();
        table.insert("occurrence:7".into(), trace("t:first"));
        table.insert("occurrence:7".into(), trace("t:second"));
        assert_eq!(table.len(), 1, "one row, replaced");
        assert_eq!(table.get("occurrence:7").map(|t| t.node_id.as_str()), Some("t:second"));
        assert_eq!(table.age_order_ids(), vec!["occurrence:7".to_string()]);
    }

    #[test]
    fn the_oldest_is_expired_first_and_says_how_many() {
        let mut table = SelectionTraces::default();
        for n in 1..=5 {
            table.insert(format!("occurrence:{n}"), trace("t:n"));
        }
        assert_eq!(table.expire(3), 2);
        assert_eq!(table.len(), 3);
        assert!(table.get("occurrence:1").is_none());
        assert!(table.get("occurrence:2").is_none());
        assert!(table.get("occurrence:3").is_some());
        assert_eq!(table.age_order_ids(), vec!["occurrence:3".to_string(), "occurrence:4".to_string(), "occurrence:5".to_string()]);
        assert_eq!(table.expire(3), 0, "nothing more to take");
    }

    #[test]
    fn age_is_the_order_the_ids_were_allocated_in_not_the_order_the_digits_sort_in() {
        let mut table = SelectionTraces::default();
        // `occurrence:10` was allocated after `occurrence:2`, however the digits sort as text.
        table.insert("occurrence:2".into(), trace("t:a"));
        table.insert("occurrence:10".into(), trace("t:b"));
        assert_eq!(table.age_order_ids(), vec!["occurrence:2".to_string(), "occurrence:10".to_string()]);
        table.expire(1);
        assert!(table.get("occurrence:2").is_none(), "the older id is the one expired");
        assert!(table.get("occurrence:10").is_some());
    }

    #[test]
    fn a_copy_keeps_what_it_saw() {
        // What an epoch's rollback restores: a copy shares every page and the queue, and a write in either leaves
        // the other alone (spec 20).
        let mut table = SelectionTraces::default();
        for n in 1..=80 {
            table.insert(format!("occurrence:{n}"), trace("t:n"));
        }
        let mut copy = table.clone();
        copy.insert("occurrence:200".into(), trace("t:copy"));
        assert!(copy.get("occurrence:200").is_some());
        assert!(table.get("occurrence:200").is_none());
        assert_eq!(table.expire(79), 1);
        assert!(copy.get("occurrence:1").is_some(), "the copy still holds what it saw");
        assert_eq!(copy.len(), 81);
    }

    #[test]
    fn an_opaque_id_a_checkpoint_brought_is_kept_and_expired_last() {
        // A hand-written checkpoint can carry a trace under an id the domain never allocated; it is kept by its
        // text, and it is younger than every allocated id because its number is unknown.
        let mut table = SelectionTraces::default();
        table.insert("weird".into(), trace("t:weird"));
        table.insert("occurrence:3".into(), trace("t:three"));
        assert_eq!(table.get("weird").map(|t| t.node_id.as_str()), Some("t:weird"));
        assert_eq!(
            table.age_order_ids(),
            vec!["occurrence:3".to_string(), "weird".to_string()]
        );
        assert_eq!(table.expire(1), 1);
        assert!(table.get("occurrence:3").is_none());
        assert!(table.get("weird").is_some());
        // Two ids that share a number are ordered by their text.
        let mut tied = SelectionTraces::default();
        tied.insert("a:5".into(), trace("t:a"));
        tied.insert("b:5".into(), trace("t:b"));
        assert_eq!(tied.age_order_ids(), vec!["a:5".to_string(), "b:5".to_string()]);
    }

    #[test]
    fn traces_round_trip_through_a_checkpoint_in_any_order() {
        let mut table = SelectionTraces::default();
        for n in 1..=80 {
            table.insert(format!("occurrence:{n}"), trace("t:n"));
        }
        // A checkpoint's map spells them in key order, which is not age order.
        let mut entries: Vec<(String, SelectionExplanation)> =
            table.iter().map(|(id, t)| (id.to_string(), t.clone())).collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let restored = SelectionTraces::from_entries(entries);
        assert_eq!(restored.len(), table.len());
        assert_eq!(restored.age_order_ids(), table.age_order_ids());
        for n in 1..=80 {
            assert!(restored.get(&format!("occurrence:{n}")).is_some());
        }
    }
}
