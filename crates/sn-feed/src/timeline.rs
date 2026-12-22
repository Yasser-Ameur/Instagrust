//! A timeline: the newest entries of a viewer's ordinary followees, newest first and capped, and
//! the merge of a timeline with the lists of the big authors the viewer follows.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

use roaring::RoaringTreemap;

/// One post in a timeline or an author list. The author is kept as a user id, not a dense id:
/// the hidden set and `Unfollowed` name users by id, and the build's posts carry no dense id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub feed_id: i64,
    pub post_id: i64,
    pub author_id: i64,
}

/// Entries ordered by feed id, newest first, at most `capacity`, each feed id once. Feed ids are
/// unique per post, so a feed id seen twice is the same post delivered twice.
#[derive(Clone, Debug)]
pub struct Timeline {
    entries: VecDeque<Entry>,
    capacity: usize,
    /// The followees whose posts come from their author lists at read time: those above the
    /// fan-out threshold when the timeline was built, and those found big since (sorted).
    pub big_authors: Vec<i64>,
    /// The version of the engine's big author set this timeline has taken in.
    pub big_seen: u64,
    /// Every post of the timeline's authors with a feed id at or above this is in it (once
    /// filtered); below it some may be missing, because the cap pushed them out or the build
    /// read only the newest. `i64::MIN` while nothing was left out.
    pub floor: i64,
}

impl Timeline {
    pub fn new(capacity: usize) -> Timeline {
        Timeline {
            entries: VecDeque::with_capacity(capacity.min(1024)),
            capacity: capacity.max(1),
            big_authors: Vec::new(),
            big_seen: 0,
            floor: i64::MIN,
        }
    }

    /// Inserts in feed id order. A repeat changes nothing; an entry older than every entry of
    /// a full timeline is dropped; otherwise the oldest entry leaves when the cap is passed.
    /// Returns whether the entry was added.
    pub fn insert(&mut self, e: Entry) -> bool {
        // Newest first: the place is after every entry with a larger feed id.
        let at = self.entries.partition_point(|x| x.feed_id > e.feed_id);
        if self.entries.get(at).is_some_and(|x| x.feed_id == e.feed_id) {
            return false;
        }
        if at >= self.capacity {
            self.floor = self.floor.max(e.feed_id.saturating_add(1));
            return false;
        }
        self.entries.insert(at, e);
        if self.entries.len() > self.capacity
            && let Some(out) = self.entries.pop_back()
        {
            self.floor = self.floor.max(out.feed_id.saturating_add(1));
        }
        true
    }

    pub fn remove_author(&mut self, author_id: i64) {
        self.entries.retain(|e| e.author_id != author_id);
        self.big_authors.retain(|a| *a != author_id);
    }

    pub fn remove_post(&mut self, post_id: i64) {
        self.entries.retain(|e| e.post_id != post_id);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.entries.iter().copied().collect()
    }
}

/// A k-way merge of lists each ordered newest first, newest feed id first, each feed id once,
/// below `before` when given.
pub struct Merge {
    lists: Vec<Vec<Entry>>,
    heads: BinaryHeap<(i64, Reverse<usize>, Reverse<usize>)>,
    last: Option<i64>,
}

impl Merge {
    pub fn new(lists: Vec<Vec<Entry>>, before: Option<i64>) -> Merge {
        let mut heads = BinaryHeap::with_capacity(lists.len());
        for (li, list) in lists.iter().enumerate() {
            let start = before.map_or(0, |b| list.partition_point(|e| e.feed_id >= b));
            if let Some(e) = list.get(start) {
                heads.push((e.feed_id, Reverse(li), Reverse(start)));
            }
        }
        Merge {
            lists,
            heads,
            last: None,
        }
    }
}

impl Iterator for Merge {
    type Item = Entry;

    fn next(&mut self) -> Option<Entry> {
        while let Some((_, Reverse(li), Reverse(at))) = self.heads.pop() {
            let list = self.lists.get(li)?;
            let e = *list.get(at)?;
            if let Some(next) = list.get(at + 1) {
                self.heads
                    .push((next.feed_id, Reverse(li), Reverse(at + 1)));
            }
            if self.last == Some(e.feed_id) {
                continue;
            }
            self.last = Some(e.feed_id);
            return Some(e);
        }
        None
    }
}

/// Whether a feed may show the entry: its author is not in the viewer's hidden set (blocks
/// either way and mutes) and the viewer did not mark the post not interested.
pub fn shown(e: &Entry, hidden: &RoaringTreemap, not_interested: &RoaringTreemap) -> bool {
    let author = u64::try_from(e.author_id).ok();
    let post = u64::try_from(e.post_id).ok();
    !author.is_some_and(|a| hidden.contains(a)) && !post.is_some_and(|p| not_interested.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(feed_id: i64, author_id: i64) -> Entry {
        Entry {
            feed_id,
            post_id: feed_id + 1_000,
            author_id,
        }
    }

    fn feed_ids(t: &Timeline) -> Vec<i64> {
        t.entries().iter().map(|x| x.feed_id).collect()
    }

    #[test]
    fn timeline_insert_keeps_order() {
        let mut t = Timeline::new(10);
        for f in [5, 9, 1, 7, 3, 9, 5] {
            t.insert(e(f, 1));
        }
        assert_eq!(feed_ids(&t), vec![9, 7, 5, 3, 1]);
        assert!(!t.insert(e(7, 2)), "a repeat of a feed id is the same post");
        assert_eq!(t.len(), 5);
    }

    #[test]
    fn timeline_cap() {
        let mut t = Timeline::new(3);
        for f in [10, 20, 30, 40] {
            t.insert(e(f, 1));
        }
        assert_eq!(
            feed_ids(&t),
            vec![40, 30, 20],
            "the oldest leaves past the cap"
        );
        assert_eq!(t.floor, 11, "below the entry pushed out nothing is known");
        assert!(!t.insert(e(5, 1)), "older than a full timeline is dropped");
        assert_eq!(t.floor, 11);
        assert!(t.insert(e(25, 1)));
        assert_eq!(feed_ids(&t), vec![40, 30, 25]);
        assert_eq!(t.floor, 21);
    }

    #[test]
    fn merge_big_authors() {
        let timeline = vec![e(90, 1), e(60, 2), e(30, 1)];
        let big_a = vec![e(95, 7), e(61, 7), e(10, 7)];
        let big_b = vec![e(80, 8), e(60, 2)];
        let all: Vec<i64> = Merge::new(vec![timeline.clone(), big_a.clone(), big_b.clone()], None)
            .map(|x| x.feed_id)
            .collect();
        assert_eq!(
            all,
            vec![95, 90, 80, 61, 60, 30, 10],
            "newest first, a repeat once"
        );
        let below: Vec<i64> = Merge::new(vec![timeline, big_a, big_b], Some(61))
            .map(|x| x.feed_id)
            .collect();
        assert_eq!(
            below,
            vec![60, 30, 10],
            "the cursor itself and above are skipped"
        );
    }

    #[test]
    fn filter_hidden_and_not_interested() {
        let hidden: RoaringTreemap = [2u64].into_iter().collect();
        let not_interested: RoaringTreemap = [1_030u64].into_iter().collect();
        let kept: Vec<i64> = [e(10, 1), e(20, 2), e(30, 3), e(40, 1)]
            .iter()
            .filter(|x| shown(x, &hidden, &not_interested))
            .map(|x| x.feed_id)
            .collect();
        assert_eq!(
            kept,
            vec![10, 40],
            "author 2 is hidden, post 1030 not interested"
        );
    }
}
