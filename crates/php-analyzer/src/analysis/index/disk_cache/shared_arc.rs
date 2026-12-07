//! A snapshot-local object table for the shared subgraphs in indexed types.

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::sync::Arc;

use hashbrown::HashMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use smallvec::SmallVec;

type Tables = RefCell<HashMap<TypeId, Box<dyn Any>>>;

thread_local! {
    static WRITING: Tables = RefCell::default();
    static READING: Tables = RefCell::default();
}

fn with_table<T, R>(
    tables: &'static std::thread::LocalKey<Tables>,
    use_table: impl FnOnce(&mut T) -> R,
) -> R
where
    T: Default + 'static,
{
    tables.with_borrow_mut(|tables| {
        let table = tables
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::<T>::default());
        use_table(table.downcast_mut::<T>().expect("snapshot table type"))
    })
}

pub(super) fn in_snapshot<R>(operation: impl FnOnce() -> R) -> R {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            WRITING.with_borrow_mut(HashMap::clear);
            READING.with_borrow_mut(HashMap::clear);
        }
    }
    let _clear = Clear;
    operation()
}

#[derive(Deserialize, Serialize)]
enum Shared<T> {
    Reference(u32),
    Value(u32, T),
}

// Encoder ordinals are dense within each type. Children can finish decoding
// before their parents, so a slot may temporarily be empty. Keep the allocation
// bounded even when a corrupt snapshot presents a very large ordinal.
const DENSE_ORDINALS: u32 = 1024;

struct ReadTable<T: ?Sized> {
    dense: SmallVec<[Option<Arc<T>>; 4]>,
    overflow: HashMap<u32, Arc<T>>,
}

impl<T: ?Sized> Default for ReadTable<T> {
    fn default() -> Self {
        Self {
            dense: SmallVec::new(),
            overflow: HashMap::new(),
        }
    }
}

impl<T: ?Sized> ReadTable<T> {
    fn get(&self, ordinal: u32) -> Option<&Arc<T>> {
        if ordinal < DENSE_ORDINALS {
            self.dense.get(ordinal as usize)?.as_ref()
        } else {
            self.overflow.get(&ordinal)
        }
    }

    fn insert(&mut self, ordinal: u32, value: Arc<T>) -> Option<Arc<T>> {
        if ordinal < DENSE_ORDINALS {
            let slot = ordinal as usize;
            if slot >= self.dense.len() {
                self.dense.resize_with(slot + 1, || None);
            }
            self.dense[slot].replace(value)
        } else {
            self.overflow.insert(ordinal, value)
        }
    }
}

pub(crate) fn serialize<T, S>(value: &Arc<T>, serializer: S) -> Result<S::Ok, S::Error>
where
    T: ?Sized + 'static,
    Arc<T>: Serialize,
    S: Serializer,
{
    let (ordinal, first) = with_table::<HashMap<*const T, u32>, _>(&WRITING, |table| {
        let next = table.len() as u32;
        let entry = table.entry(Arc::as_ptr(value));
        match entry {
            hashbrown::hash_map::Entry::Occupied(entry) => (*entry.get(), false),
            hashbrown::hash_map::Entry::Vacant(entry) => (*entry.insert(next), true),
        }
    });
    if first {
        Shared::Value(ordinal, value).serialize(serializer)
    } else {
        Shared::<&Arc<T>>::Reference(ordinal).serialize(serializer)
    }
}

pub(crate) fn deserialize<'de, T, D>(deserializer: D) -> Result<Arc<T>, D::Error>
where
    T: ?Sized + 'static,
    Arc<T>: Deserialize<'de>,
    D: Deserializer<'de>,
{
    restore(Shared::<Arc<T>>::deserialize(deserializer)?)
}

fn restore<T: ?Sized + 'static, E: serde::de::Error>(shared: Shared<Arc<T>>) -> Result<Arc<T>, E> {
    with_table::<ReadTable<T>, _>(&READING, |table| match shared {
        Shared::Reference(ordinal) => table
            .get(ordinal)
            .cloned()
            .ok_or_else(|| serde::de::Error::custom("missing shared index record")),
        Shared::Value(ordinal, value) => {
            if table.insert(ordinal, Arc::clone(&value)).is_some() {
                return Err(serde::de::Error::custom("duplicate shared index record"));
            }
            Ok(value)
        }
    })
}

pub(crate) mod string {
    use std::borrow::Cow;

    use super::*;

    pub(crate) use super::serialize;

    #[derive(Deserialize)]
    enum SharedString<'a> {
        Reference(u32),
        Value(u32, #[serde(borrow)] Cow<'a, str>),
    }

    pub(crate) fn deserialize<'de, D>(deserializer: D) -> Result<Arc<str>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let shared = match SharedString::deserialize(deserializer)? {
            SharedString::Reference(ordinal) => Shared::Reference(ordinal),
            SharedString::Value(ordinal, text) => {
                Shared::Value(ordinal, crate::analysis::index_strings::intern(&text))
            }
        };
        restore(shared)
    }
}

pub(crate) mod optional {
    use super::*;

    struct ArcRef<'a, T: ?Sized>(&'a Arc<T>);

    impl<T: ?Sized + 'static> Serialize for ArcRef<'_, T>
    where
        Arc<T>: Serialize,
    {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            super::serialize(self.0, serializer)
        }
    }

    struct ArcValue<T: ?Sized>(Arc<T>);

    impl<'de, T: ?Sized + 'static> Deserialize<'de> for ArcValue<T>
    where
        Arc<T>: Deserialize<'de>,
    {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            super::deserialize(deserializer).map(Self)
        }
    }

    pub(crate) fn serialize<T, S>(value: &Option<Arc<T>>, serializer: S) -> Result<S::Ok, S::Error>
    where
        T: ?Sized + 'static,
        Arc<T>: Serialize,
        S: Serializer,
    {
        value.as_ref().map(ArcRef).serialize(serializer)
    }

    pub(crate) fn deserialize<'de, T, D>(deserializer: D) -> Result<Option<Arc<T>>, D::Error>
    where
        T: ?Sized + 'static,
        Arc<T>: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Option::<ArcValue<T>>::deserialize(deserializer).map(|value| value.map(|value| value.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Deserialize, Serialize)]
    struct Node(#[serde(with = "super")] Arc<Vec<Node>>);

    #[derive(Deserialize, Serialize)]
    struct Name(#[serde(with = "string")] Arc<str>);

    #[test]
    fn restores_references_past_the_dense_ordinal_limit() {
        let mut names: Vec<_> = (0..=DENSE_ORDINALS)
            .map(|ordinal| Name(ordinal.to_string().into()))
            .collect();
        names.push(Name(names.last().unwrap().0.clone()));
        let config = bincode::config::standard();
        let bytes = in_snapshot(|| bincode::serde::encode_to_vec(&names, config)).unwrap();
        let (restored, consumed): (Vec<Name>, _) =
            in_snapshot(|| bincode::serde::borrow_decode_from_slice(&bytes, config)).unwrap();
        assert_eq!(consumed, bytes.len());
        assert_eq!(restored.len(), names.len());
        for (expected, actual) in names.iter().zip(&restored) {
            assert_eq!(expected.0, actual.0);
        }
        let [last, reference] = &restored[restored.len() - 2..] else {
            unreachable!();
        };
        assert!(Arc::ptr_eq(&last.0, &reference.0));
    }

    #[test]
    fn restore_shares_names_across_snapshots_in_the_active_scan() {
        use crate::analysis::index_strings::ScanStrings;

        let original = Name("sharedMemberName".into());
        let config = bincode::config::standard();
        let bytes = in_snapshot(|| bincode::serde::encode_to_vec(&original, config)).unwrap();
        let decode = || {
            let (name, consumed): (Name, _) =
                in_snapshot(|| bincode::serde::borrow_decode_from_slice(&bytes, config)).unwrap();
            assert_eq!(consumed, bytes.len());
            name.0
        };
        let pool = Arc::new(ScanStrings::default());
        let first = {
            let _active = pool.install();
            let first = decode();
            assert!(Arc::ptr_eq(&first, &decode()));
            first
        };
        assert_eq!(first, decode());
        assert!(!Arc::ptr_eq(&first, &decode()));
        drop(pool);
        assert_eq!(Arc::strong_count(&first), 1);
    }

    #[test]
    fn snapshots_preserve_nested_sharing_without_retaining_the_graph() {
        let leaf = Node(Arc::new(Vec::new()));
        let branch = Node(Arc::new(vec![leaf.clone(), leaf.clone()]));
        let root = (branch.clone(), leaf, branch);
        let format = bincode::config::standard();

        for _ in 0..2 {
            let bytes = in_snapshot(|| bincode::serde::encode_to_vec(&root, format)).unwrap();
            let ((left, leaf, right), _): ((Node, Node, Node), _) =
                in_snapshot(|| bincode::serde::decode_from_slice(&bytes, format)).unwrap();
            assert!(Arc::ptr_eq(&left.0, &right.0));
            assert!(Arc::ptr_eq(&left.0[0].0, &leaf.0));
            assert!(Arc::ptr_eq(&left.0[1].0, &leaf.0));
            assert_eq!(Arc::strong_count(&left.0), 2);
        }
    }
}
