//! What all copies in the SVG of one document take: each `<svg>` and box is limited by itself
//! (`super::build`), but there may be any number of them

use crate::maps::{HashMap, HashSet};

use super::User;
use crate::NodeId;

/// How much all copies in one document may take, in path elements: some more than those of one tree may. The one
/// that uses it up may go over it, as elements, their outlines and lines are each limited to what is left
pub(crate) const MOST_WORK: usize = 1 << 22;

/// What is built with copies, and what they take. One is built with the room the others leave
#[derive(Debug)]
pub(crate) struct Ledger {
    by: HashMap<User, usize>,
    total: usize,
    most: usize,
    /// the `<svg>`s that had something left out as others took too much, and how much those take less since
    short: HashSet<NodeId>,
    freed: usize,
}

/// From how much more room on what was left out is tried again
const WORTH: usize = MOST_WORK / 8;

impl Default for Ledger {
    fn default() -> Self {
        Self {
            by: HashMap::default(),
            total: 0,
            most: MOST_WORK,
            short: HashSet::default(),
            freed: 0,
        }
    }
}

impl Ledger {
    /// What the copies `user` is built with may take
    pub(super) fn room(&self, user: User) -> usize {
        let own = self.by.get(&user).copied().unwrap_or(0);
        self.most.saturating_sub(self.total - own)
    }

    /// Those `user` is built with take `work` now
    pub(crate) fn set(&mut self, user: User, work: usize) {
        let before = match work {
            0 => self.by.remove(&user),
            _ => self.by.insert(user, work),
        };
        let before = before.unwrap_or(0);
        self.total = self.total + work - before;
        self.freed += before.saturating_sub(work);
    }

    /// Something was left out of the `<svg>` `node`, or not
    pub(crate) fn set_short(&mut self, node: NodeId, is: bool) {
        // one that is too much by itself is so again
        if is && self.room(User::Content(node)) < self.most {
            self.short.insert(node);
        } else {
            self.short.remove(&node);
        }
    }

    /// The `<svg>`s to build again for the room there is now
    pub(super) fn take_short(&mut self) -> HashSet<NodeId> {
        if self.short.is_empty() {
            self.freed = 0;
        }
        if self.freed < WORTH {
            return HashSet::default();
        }
        self.freed = 0;
        std::mem::take(&mut self.short)
    }

    /// `node` is gone
    pub(crate) fn forget(&mut self, node: NodeId) {
        self.set(User::Content(node), 0);
        self.set(User::Box(node), 0);
        self.short.remove(&node);
    }

    pub(super) fn total(&self) -> usize {
        self.total
    }

    /// They may take `most` in all, if that is less
    pub(super) fn limit(&mut self, most: usize) {
        self.most = most.min(MOST_WORK);
    }
}
