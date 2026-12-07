//! Stable ordering for the pending files in a workspace scan.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Rank {
    Classmap,
    AutoloadPath,
    Preferred,
    Secondary,
    FilenameAlias,
    Normal,
}

type Slot = (Rank, i64, usize);

struct File {
    path: PathBuf,
    vendor: bool,
    slot: Option<Slot>,
}

enum StemFiles {
    One(usize),
    Many(Box<StemGroup>),
}

struct StemGroup {
    ids: Vec<usize>,
    remaining: usize,
}

impl StemFiles {
    fn push(&mut self, id: usize) {
        match self {
            Self::One(previous) => {
                *self = Self::Many(Box::new(StemGroup {
                    ids: vec![*previous, id],
                    remaining: 2,
                }));
            }
            Self::Many(group) => {
                group.ids.push(id);
                group.remaining += 1;
            }
        }
    }

    fn ids(&self) -> &[usize] {
        match self {
            Self::One(id) => std::slice::from_ref(id),
            Self::Many(group) => &group.ids,
        }
    }
}

pub(super) struct ScanQueue {
    pending: BTreeSet<Slot>,
    next_normal: usize,
    files: Vec<Option<File>>,
    by_stem: HashMap<Box<str>, StemFiles>,
    first_order: i64,
    last_order: i64,
}

impl FromIterator<(PathBuf, bool)> for ScanQueue {
    fn from_iter<T: IntoIterator<Item = (PathBuf, bool)>>(files: T) -> Self {
        let mut by_stem: HashMap<Box<str>, StemFiles> = HashMap::new();
        let files: Vec<_> = files
            .into_iter()
            .enumerate()
            .map(|(id, (path, vendor))| {
                if let Some(stem) = file_stem(&path) {
                    let mut add = |key: String| match by_stem.entry(key.into_boxed_str()) {
                        std::collections::hash_map::Entry::Occupied(mut entry) => {
                            entry.get_mut().push(id)
                        }
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            entry.insert(StemFiles::One(id));
                        }
                    };
                    if let Some(alias) = class_filename_alias(&stem) {
                        add(alias);
                    }
                    add(stem);
                }
                Some(File {
                    path,
                    vendor,
                    slot: None,
                })
            })
            .collect();
        Self {
            pending: BTreeSet::new(),
            next_normal: 0,
            first_order: 0,
            last_order: files.len() as i64,
            files,
            by_stem,
        }
    }
}

impl ScanQueue {
    pub(super) fn pop_front(&mut self) -> Option<(PathBuf, bool)> {
        // Every rearranged candidate either has a higher rank or was
        // moved back to the front of the normal rank.
        let id = match self.pending.pop_first() {
            Some((_, _, id)) => id,
            None => self.pop_normal()?,
        };
        let file = self.files[id].take().expect("queued scan file");
        if let Some(stem) = normalized_stem(&file.path) {
            self.remove_stem(&stem);
            if let Some(alias) = class_filename_alias(&stem) {
                self.remove_stem(&alias);
            }
            if self.by_stem.capacity() > 64 && self.by_stem.len() <= self.by_stem.capacity() / 4 {
                self.by_stem.shrink_to_fit();
            }
        }
        Some((file.path, file.vendor))
    }

    fn pop_normal(&mut self) -> Option<usize> {
        while let Some(file) = self.files.get(self.next_normal) {
            let id = self.next_normal;
            self.next_normal += 1;
            if let Some(file) = file {
                debug_assert!(file.slot.is_none());
                return Some(id);
            }
        }
        None
    }

    fn remove_stem(&mut self, stem: &str) {
        match self.by_stem.get_mut(stem).expect("stem for queued file") {
            StemFiles::One(_) => {
                self.by_stem.remove(stem);
            }
            slot @ StemFiles::Many(_) => {
                let StemFiles::Many(group) = slot else {
                    unreachable!()
                };
                group.remaining -= 1;
                // Retain at most twice the live candidates. Compact in
                // batches so directories full of index.php don't do a
                // linear search on every pop.
                if group.remaining <= group.ids.len() / 2 {
                    group.ids.retain(|&id| self.files[id].is_some());
                    if let [id] = group.ids.as_slice() {
                        *slot = StemFiles::One(*id);
                    } else {
                        group.ids.shrink_to_fit();
                    }
                }
            }
        }
    }

    pub(super) fn reprioritize_stems<'a>(
        &mut self,
        stems: impl IntoIterator<Item = &'a str>,
        rank: impl Fn(&Path) -> Rank,
    ) {
        let candidates: HashSet<_> = stems
            .into_iter()
            .filter_map(|stem| self.by_stem.get(stem))
            .flat_map(StemFiles::ids)
            .copied()
            .collect();
        let changes = self.rank_changes(candidates, rank);
        self.apply_changes(changes);
    }

    pub(super) fn reprioritize_all(&mut self, rank: impl Fn(&Path) -> Rank) {
        // The cursor advances only when there are no rearranged candidates,
        // so no live slot can precede it.
        let changes = self.rank_changes(self.next_normal..self.files.len(), rank);
        self.apply_changes(changes);
    }

    fn rank_changes(
        &self,
        candidates: impl IntoIterator<Item = usize>,
        rank: impl Fn(&Path) -> Rank,
    ) -> Vec<(Slot, Rank)> {
        candidates
            .into_iter()
            .filter_map(|id| {
                let file = self.files[id].as_ref()?;
                let new_rank = rank(&file.path);
                let previous = file.slot.unwrap_or((Rank::Normal, id as i64, id));
                (new_rank != previous.0).then_some((previous, new_rank))
            })
            .collect()
    }

    fn apply_changes(&mut self, mut changes: Vec<(Slot, Rank)>) {
        changes.sort_unstable_by_key(|&(previous, _)| previous);
        // A stable sort puts files from an earlier rank before the existing
        // members of the new rank, and files from a later rank after them.
        for &(previous, rank) in changes.iter().rev().filter(|&&(old, new)| old.0 < new) {
            self.first_order -= 1;
            self.move_file(previous, (rank, self.first_order, previous.2));
        }
        for (previous, rank) in changes.into_iter().filter(|&(old, new)| old.0 > new) {
            self.last_order += 1;
            self.move_file(previous, (rank, self.last_order, previous.2));
        }
    }

    fn move_file(&mut self, previous: Slot, next: Slot) {
        self.pending.remove(&previous);
        self.pending.insert(next);
        self.files[next.2].as_mut().expect("queued scan file").slot = Some(next);
    }
}

pub(super) fn file_stem(path: &Path) -> Option<String> {
    normalized_stem(path).map(Cow::into_owned)
}

fn normalized_stem(path: &Path) -> Option<Cow<'_, str>> {
    let stem = path.file_stem()?.to_str()?;
    Some(if stem.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Cow::Owned(stem.to_ascii_lowercase())
    } else {
        Cow::Borrowed(stem)
    })
}

pub(super) fn class_filename_alias(stem: &str) -> Option<String> {
    let (first, rest) = stem.split_once('-')?;
    let name = match first {
        "class" | "interface" | "trait" | "enum" if !rest.is_empty() => rest,
        _ => stem,
    };
    Some(name.replace('-', "_"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn popped_names_and_aliases_are_released_through_stem_collisions() {
        let mut queue: ScanQueue = (0..128)
            .map(|index| (PathBuf::from(format!("{index}/Class-INDEX.php")), false))
            .chain([(PathBuf::from("actual/index.php"), false)])
            .collect();
        for _ in 0..100 {
            queue.pop_front().unwrap();
        }
        let examined = Cell::new(0);
        queue.reprioritize_stems(["class-index", "index"], |path| {
            examined.set(examined.get() + 1);
            if path.starts_with("actual") {
                Rank::Classmap
            } else {
                Rank::Normal
            }
        });
        assert_eq!(examined.get(), 29);
        assert_eq!(queue.pop_front().unwrap().0, Path::new("actual/index.php"));
        assert!(queue.by_stem["index"].ids().len() < 56);
        for _ in 0..27 {
            queue.pop_front().unwrap();
        }
        assert!(matches!(queue.by_stem["class-index"], StemFiles::One(_)));
        assert!(matches!(queue.by_stem["index"], StemFiles::One(_)));
        assert!(queue.pop_front().is_some());
        assert!(queue.by_stem.is_empty());
        assert!(queue.pop_front().is_none());
    }

    #[test]
    fn rank_changes_keep_current_order_for_ties_and_skip_popped_files() {
        let paths = [
            "first.php",
            "second.php",
            "third.php",
            "fourth.php",
            "fifth.php",
        ];
        let mut queue: ScanQueue = paths.into_iter().map(|path| (path.into(), false)).collect();
        queue.reprioritize_all(|path| match path.to_str().unwrap() {
            "second.php" => Rank::Preferred,
            "fourth.php" => Rank::Secondary,
            _ => Rank::Normal,
        });
        let examined = Cell::new(0);
        queue.reprioritize_stems(["first", "second", "fifth"], |_| {
            examined.set(examined.get() + 1);
            Rank::Secondary
        });
        assert_eq!(examined.get(), 3);
        assert_eq!(queue.pop_front().unwrap().0, Path::new(paths[1]));
        queue.reprioritize_stems(["second"], |_| panic!("already popped"));
        let remaining: Vec<_> =
            std::iter::from_fn(|| queue.pop_front().map(|file| file.0)).collect();
        assert_eq!(
            remaining,
            [paths[3], paths[0], paths[4], paths[2]].map(PathBuf::from)
        );
    }

    #[test]
    fn demotion_keeps_previously_prioritized_files_before_unmoved_files() {
        let paths = ["first.php", "second.php", "third.php", "fourth.php"];
        let mut queue: ScanQueue = paths.into_iter().map(|path| (path.into(), false)).collect();
        queue.reprioritize_stems(["third", "fourth"], |_| Rank::Classmap);
        queue.reprioritize_all(|path| {
            if path == Path::new("fourth.php") {
                Rank::Classmap
            } else {
                Rank::Normal
            }
        });
        assert_eq!(queue.pop_front().unwrap().0, Path::new(paths[3]));
        assert_eq!(queue.pop_front().unwrap().0, Path::new(paths[2]));
        assert_eq!(queue.pop_front().unwrap().0, Path::new(paths[0]));
        assert_eq!(queue.pop_front().unwrap().0, Path::new(paths[1]));
        assert!(queue.pop_front().is_none());
    }
}
