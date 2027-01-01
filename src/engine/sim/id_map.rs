//! A map by entity id for what the sim looks up per unit per tick: a lookup
//! or insert is two array reads, with no search and no allocation per entry.
//!
//! Entries sit in one `Vec` in the order they were added; `slot` says where
//! each id's is. A slot counts only if the entry it names has that id, so
//! [`IdMap::clear`] needn't touch the slots. It costs 4 bytes per id up to
//! the highest used, as `EntityWorld`'s own index does, so it's for entity
//! ids only (they're given out in sequence), not jammer fakes'.
//!
//! The entries' order depends on the order of writes, so nothing outside
//! walks them unsorted: [`IdMap::sorted`] is id order, and so is what's
//! saved, which has a `BTreeMap`'s form.

use super::entity::EntityId;

#[derive(Clone, Debug)]
pub struct IdMap<T> {
    entries: Vec<(EntityId, T)>,
    /// By id: the index in `entries` its entry would have.
    slot: Vec<u32>,
}

impl<T> Default for IdMap<T> {
    fn default() -> Self {
        Self { entries: Vec::new(), slot: Vec::new() }
    }
}

impl<T> IdMap<T> {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Empties it, keeping its storage.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn index(&self, id: EntityId) -> Option<usize> {
        let i = *self.slot.get(id as usize)? as usize;
        self.entries.get(i).is_some_and(|e| e.0 == id).then_some(i)
    }

    pub fn get(&self, id: &EntityId) -> Option<&T> {
        self.index(*id).map(|i| &self.entries[i].1)
    }

    pub fn get_mut(&mut self, id: &EntityId) -> Option<&mut T> {
        self.index(*id).map(|i| &mut self.entries[i].1)
    }

    /// Sets `id`'s value, in place of any it had.
    pub fn insert(&mut self, id: EntityId, value: T) {
        match self.index(id) {
            Some(i) => self.entries[i].1 = value,
            None => self.push(id, value),
        }
    }

    /// `id`'s value, added as the default if it has none.
    pub fn or_default(&mut self, id: EntityId) -> &mut T
    where
        T: Default,
    {
        let i = self.index(id).unwrap_or_else(|| {
            self.push(id, T::default());
            self.entries.len() - 1
        });
        &mut self.entries[i].1
    }

    /// Adds an entry for `id`, which has none.
    fn push(&mut self, id: EntityId, value: T) {
        if self.slot.len() <= id as usize {
            self.slot.resize(id as usize + 1, 0);
        }
        self.slot[id as usize] = self.entries.len() as u32;
        self.entries.push((id, value));
    }

    /// Drops the entries of the ids `keep` is false for (asked in no set
    /// order).
    pub fn retain(&mut self, keep: impl Fn(EntityId) -> bool) {
        self.entries.retain(|e| keep(e.0));
        for (i, e) in self.entries.iter().enumerate() {
            self.slot[e.0 as usize] = i as u32;
        }
    }

    /// The entries in id order.
    pub fn sorted(&self) -> Vec<(EntityId, &T)> {
        let mut out: Vec<_> = self.entries.iter().map(|(id, v)| (*id, v)).collect();
        out.sort_unstable_by_key(|e| e.0);
        out
    }
}

impl<T> Extend<(EntityId, T)> for IdMap<T> {
    fn extend<I: IntoIterator<Item = (EntityId, T)>>(&mut self, iter: I) {
        iter.into_iter().for_each(|(id, v)| self.insert(id, v));
    }
}

impl<T: serde::Serialize> serde::Serialize for IdMap<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_map(self.sorted())
    }
}

impl<'de, T: serde::Deserialize<'de>> serde::Deserialize<'de> for IdMap<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut out = Self::default();
        out.extend(std::collections::BTreeMap::<EntityId, T>::deserialize(d)?);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Any run of writes, clears and drops leaves what a `BTreeMap` would
    /// hold, saved as the same bytes.
    #[test]
    fn matches_a_btree_map() {
        let mut rng = crate::engine::sim::rng::SimRng::new(4);
        let (mut map, mut want) = (IdMap::<u64>::default(), BTreeMap::new());
        for round in 0..400 {
            if round % 7 == 0 {
                map.clear();
                want.clear();
            }
            for _ in 0..rng.next_u64() % 60 {
                let (id, v) = ((rng.next_u64() % 200) as EntityId, rng.next_u64());
                if v % 3 == 0 {
                    *map.or_default(id) ^= v;
                    *want.entry(id).or_default() ^= v;
                } else {
                    map.insert(id, v);
                    want.insert(id, v);
                }
            }
            if round % 3 == 0 {
                let n = 2 + (rng.next_u64() % 5) as EntityId;
                map.retain(|id| id % n != 0);
                want.retain(|id, _| id % n != 0);
            }
            assert_eq!((map.len(), map.is_empty()), (want.len(), want.is_empty()));
            for id in 0..210 {
                assert_eq!(map.get(&id), want.get(&id), "round {round}, id {id}");
                assert_eq!(map.get_mut(&id), want.get_mut(&id));
            }
            assert_eq!(map.sorted(), want.iter().map(|(&id, v)| (id, v)).collect::<Vec<_>>());
            let bytes = postcard::to_allocvec(&map).unwrap();
            assert_eq!(bytes, postcard::to_allocvec(&want).unwrap());
            map = postcard::from_bytes(&bytes).unwrap();
        }
    }
}
