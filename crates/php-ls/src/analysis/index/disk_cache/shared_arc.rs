//! A snapshot-local object table for the shared subgraphs in indexed types.

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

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
            std::collections::hash_map::Entry::Occupied(entry) => (*entry.get(), false),
            std::collections::hash_map::Entry::Vacant(entry) => (*entry.insert(next), true),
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
    let shared = Shared::<Arc<T>>::deserialize(deserializer)?;
    with_table::<HashMap<u32, Arc<T>>, _>(&READING, |table| match shared {
        Shared::Reference(ordinal) => table
            .get(&ordinal)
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
