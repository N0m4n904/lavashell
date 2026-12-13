// SPDX-License-Identifier: GPL-3.0-only

use std::sync::Arc;

const STEP: u32 = u64::BITS.trailing_zeros();
const SLOT_MASK: u64 = (1_u64 << STEP) - 1;
const TOP_SHIFT: u32 = (u64::BITS - 1) / STEP * STEP;

#[derive(Clone)]
pub(super) struct Trie<V> {
    root: Option<Child<V>>,
    len: usize,
}

#[derive(Clone)]
struct Branch<V> {
    prefix: u64,
    prefix_mask: u64,
    shift: u32,
    occupied: u64,
    children: Vec<Child<V>>,
}

#[derive(Clone)]
enum Child<V> {
    Leaf(u64, Arc<V>),
    Branch(Arc<Branch<V>>),
}

enum Removed<V> {
    NotFound,
    Kept(Arc<V>),
    Collapsed { value: Arc<V>, remaining: Child<V> },
}

const fn prefix_mask(shift: u32) -> u64 {
    if shift >= TOP_SHIFT {
        0
    } else {
        !0_u64 << (shift + STEP)
    }
}

const fn highest_diff_shift(a: u64, b: u64) -> u32 {
    let highest_bit = (u64::BITS - 1) - (a ^ b).leading_zeros();
    (highest_bit / STEP) * STEP
}

#[inline]
const fn child_bit(key: u64, shift: u32) -> u64 {
    1_u64 << ((key >> shift) & SLOT_MASK)
}

impl<V> Default for Trie<V> {
    fn default() -> Self {
        Self { root: None, len: 0 }
    }
}

impl<V> Trie<V> {
    #[inline]
    pub(super) fn get(&self, key: u64) -> Option<&V> {
        let mut child = self.root.as_ref()?;
        loop {
            match child {
                Child::Leaf(stored, value) => return (*stored == key).then_some(&**value),
                Child::Branch(branch) => {
                    if !branch.matches_prefix(key) {
                        return None;
                    }
                    child = branch.child(child_bit(key, branch.shift))?;
                }
            }
        }
    }

    fn contains_key(&self, key: u64) -> bool {
        self.get(key).is_some()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }
}

impl<V: Clone> Trie<V> {
    pub(super) fn get_mut(&mut self, key: u64) -> Option<&mut V> {
        if !self.contains_key(key) {
            return None;
        }
        self.root.as_mut()?.get_mut(key)
    }

    pub(super) fn insert(&mut self, key: u64, value: V) {
        let value = Arc::new(value);
        let inserted = if let Some(root) = self.root.as_mut() {
            root.insert(key, value)
        } else {
            self.root = Some(Child::Leaf(key, value));
            true
        };
        self.len += usize::from(inserted);
    }

    pub(super) fn remove(&mut self, key: u64) -> Option<Arc<V>> {
        if !self.contains_key(key) {
            return None;
        }
        let removed = match self.root.take()? {
            Child::Leaf(stored, value) if stored == key => value,
            leaf @ Child::Leaf(..) => {
                self.root = Some(leaf);
                return None;
            }
            Child::Branch(mut branch) => match Arc::make_mut(&mut branch).remove(key) {
                Removed::NotFound => {
                    self.root = Some(Child::Branch(branch));
                    return None;
                }
                Removed::Kept(value) => {
                    self.root = Some(Child::Branch(branch));
                    value
                }
                Removed::Collapsed { value, remaining } => {
                    self.root = Some(remaining);
                    value
                }
            },
        };
        self.len -= 1;
        Some(removed)
    }
}

impl<V> Branch<V> {
    #[inline]
    const fn matches_prefix(&self, key: u64) -> bool {
        (key & self.prefix_mask) == self.prefix
    }

    #[inline]
    fn position(&self, bit: u64) -> usize {
        usize::from((self.occupied & (bit - 1)).count_ones().to_le_bytes()[0])
    }

    #[inline]
    fn index_of(&self, bit: u64) -> Option<usize> {
        (self.occupied & bit != 0).then(|| self.position(bit))
    }

    #[inline]
    fn child(&self, bit: u64) -> Option<&Child<V>> {
        self.children.get(self.index_of(bit)?)
    }

    fn child_mut(&mut self, bit: u64) -> Option<&mut Child<V>> {
        let index = self.index_of(bit)?;
        self.children.get_mut(index)
    }
}

impl<V: Clone> Branch<V> {
    fn get_mut(&mut self, key: u64) -> Option<&mut V> {
        if !self.matches_prefix(key) {
            return None;
        }
        self.child_mut(child_bit(key, self.shift))?.get_mut(key)
    }

    fn insert(&mut self, key: u64, value: Arc<V>) -> bool {
        if !self.matches_prefix(key) {
            let new_shift = highest_diff_shift(self.prefix, key);
            let old_prefix = self.prefix;
            let old = Self {
                prefix: self.prefix,
                prefix_mask: self.prefix_mask,
                shift: self.shift,
                occupied: self.occupied,
                children: std::mem::take(&mut self.children),
            };
            let mask = prefix_mask(new_shift);
            let old_bit = child_bit(old_prefix, new_shift);
            let new_bit = child_bit(key, new_shift);
            self.shift = new_shift;
            self.prefix_mask = mask;
            self.prefix = key & mask;
            self.occupied = old_bit | new_bit;
            self.children = if old_bit < new_bit {
                vec![Child::Branch(Arc::new(old)), Child::Leaf(key, value)]
            } else {
                vec![Child::Leaf(key, value), Child::Branch(Arc::new(old))]
            };
            return true;
        }
        let bit = child_bit(key, self.shift);
        if let Some(child) = self.child_mut(bit) {
            child.insert(key, value)
        } else {
            let position = self.position(bit);
            self.children.insert(position, Child::Leaf(key, value));
            self.occupied |= bit;
            true
        }
    }

    fn remove(&mut self, key: u64) -> Removed<V> {
        if !self.matches_prefix(key) {
            return Removed::NotFound;
        }
        let bit = child_bit(key, self.shift);
        let Some(index) = self.index_of(bit) else {
            return Removed::NotFound;
        };
        match self.children.get_mut(index) {
            Some(Child::Leaf(stored, value)) if *stored == key => {
                let value = Arc::clone(value);
                drop(self.children.remove(index));
                self.occupied &= !bit;
                if self.children.len() == 1
                    && let Some(remaining) = self.children.pop()
                {
                    Removed::Collapsed { value, remaining }
                } else {
                    Removed::Kept(value)
                }
            }
            Some(Child::Leaf(..)) | None => Removed::NotFound,
            Some(Child::Branch(branch)) => match Arc::make_mut(branch).remove(key) {
                Removed::NotFound => Removed::NotFound,
                Removed::Kept(value) => Removed::Kept(value),
                Removed::Collapsed { value, remaining } => {
                    self.children[index] = remaining;
                    Removed::Kept(value)
                }
            },
        }
    }
}

impl<V: Clone> Child<V> {
    fn get_mut(&mut self, key: u64) -> Option<&mut V> {
        match self {
            Self::Leaf(stored, value) => (*stored == key).then(move || Arc::make_mut(value)),
            Self::Branch(branch) => Arc::make_mut(branch).get_mut(key),
        }
    }

    fn insert(&mut self, key: u64, value: Arc<V>) -> bool {
        match self {
            Self::Branch(branch) => Arc::make_mut(branch).insert(key, value),
            Self::Leaf(stored, old) if *stored == key => {
                *old = value;
                false
            }
            Self::Leaf(stored, old) => {
                let stored_key = *stored;
                let shift = highest_diff_shift(stored_key, key);
                let mask = prefix_mask(shift);
                let stored_bit = child_bit(stored_key, shift);
                let new_bit = child_bit(key, shift);
                let children = if stored_bit < new_bit {
                    vec![
                        Child::Leaf(stored_key, Arc::clone(old)),
                        Child::Leaf(key, value),
                    ]
                } else {
                    vec![
                        Child::Leaf(key, value),
                        Child::Leaf(stored_key, Arc::clone(old)),
                    ]
                };
                *self = Self::Branch(Arc::new(Branch {
                    prefix: key & mask,
                    prefix_mask: mask,
                    shift,
                    occupied: stored_bit | new_bit,
                    children,
                }));
                true
            }
        }
    }
}
