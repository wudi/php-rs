//! Native sequence, hash-table and heap storage for Ds collections.

use crate::zval::{ZRef, Zval};

pub(super) const MIN_CAPACITY: u32 = 8;
const INVALID: u32 = u32::MAX;
pub(super) fn next_capacity(n: u32, min: u32) -> u32 {
    if n <= min {
        return min;
    }
    n.checked_next_power_of_two().unwrap_or(1 << 31)
}

pub(super) fn make_ref(slot: &mut Zval) -> Zval {
    if !matches!(slot, Zval::Ref(_)) {
        *slot = Zval::Ref(ZRef::new(slot.deref()));
    }
    slot.clone()
}

pub(super) fn clone_value(v: &Zval) -> Zval {
    v.deref()
}

fn allow_slots(count: usize) -> bool {
    let bytes = count.saturating_mul(std::mem::size_of::<Zval>());
    if bytes == 0 {
        return true;
    }
    !crate::mem::demand(bytes)
}

fn try_resize_slots(buf: &mut Vec<Zval>, capacity: usize) -> bool {
    if capacity <= buf.len() {
        buf.truncate(capacity);
        return true;
    }
    if !allow_slots(capacity) {
        return false;
    }
    if buf.try_reserve_exact(capacity - buf.len()).is_err() {
        return false;
    }
    buf.resize(capacity, Zval::Undef);
    true
}

#[derive(Clone)]
pub(super) struct Seq {
    buf: Vec<Zval>,
    head: usize,
    pub size: usize,
    pub capacity: u32,
}

impl Seq {
    pub fn new() -> Self {
        let mut seq = Self {
            buf: Vec::new(),
            head: 0,
            size: 0,
            capacity: MIN_CAPACITY,
        };
        let _ = try_resize_slots(&mut seq.buf, MIN_CAPACITY as usize);
        seq
    }

    pub fn len(&self) -> usize {
        self.size
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    fn mask(&self) -> usize {
        (self.capacity as usize).saturating_sub(1)
    }

    fn slot(&self, index: usize) -> usize {
        (self.head + index) & self.mask()
    }

    pub fn get(&self, index: usize) -> Option<&Zval> {
        (index < self.size).then(|| &self.buf[self.slot(index)])
    }

    pub fn get_cloned(&self, index: usize) -> Option<Zval> {
        self.get(index).map(clone_value)
    }

    pub fn value_ref(&mut self, index: usize) -> Option<Zval> {
        if index >= self.size {
            return None;
        }
        let slot = self.slot(index);
        Some(make_ref(&mut self.buf[slot]))
    }

    fn linearize(&mut self) {
        if self.head == 0 {
            return;
        }
        let mut packed = vec![Zval::Undef; self.capacity as usize];
        for i in 0..self.size {
            packed[i] = self.buf[self.slot(i)].clone();
        }
        self.buf = packed;
        self.head = 0;
    }

    fn grow_to(&mut self, capacity: u32) -> bool {
        if capacity <= self.capacity {
            return true;
        }
        self.linearize();
        if !try_resize_slots(&mut self.buf, capacity as usize) {
            return false;
        }
        self.capacity = capacity;
        true
    }

    pub fn allocate(&mut self, capacity: u32) -> bool {
        self.grow_to(next_capacity(capacity, MIN_CAPACITY))
    }

    fn grow_for(&mut self, extra: usize) -> bool {
        let need = self.size.saturating_add(extra);
        if need > self.capacity as usize {
            self.grow_to(next_capacity(need as u32, MIN_CAPACITY))
        } else {
            true
        }
    }

    fn maybe_shrink(&mut self) {
        if (self.size as u32) <= self.capacity / 4 && self.capacity / 2 >= MIN_CAPACITY {
            self.linearize();
            let next = self.capacity / 2;
            self.buf.truncate(next as usize);
            self.capacity = next;
        }
    }

    /// Whether one more value fits without growing.
    pub fn has_room(&self) -> bool {
        self.size < self.capacity as usize
    }

    pub fn push(&mut self, value: Zval) -> bool {
        if !self.grow_for(1) {
            return false;
        }
        let tail = self.slot(self.size);
        self.buf[tail] = value;
        self.size += 1;
        true
    }

    pub fn unshift(&mut self, values: Vec<Zval>) -> bool {
        for value in values.into_iter().rev() {
            if !self.unshift_one(value) {
                return false;
            }
        }
        true
    }

    pub fn unshift_one(&mut self, value: Zval) -> bool {
        if !self.grow_for(1) {
            return false;
        }
        self.head = self.head.wrapping_sub(1) & self.mask();
        self.buf[self.head] = value;
        self.size += 1;
        true
    }

    pub fn insert(&mut self, index: usize, values: Vec<Zval>) -> bool {
        if !self.grow_for(values.len()) {
            return false;
        }
        self.linearize();
        let at = index.min(self.size);
        let extra = values.len();
        for i in (at..self.size).rev() {
            self.buf[i + extra] = std::mem::replace(&mut self.buf[i], Zval::Undef);
        }
        for (i, value) in values.into_iter().enumerate() {
            self.buf[at + i] = value;
        }
        self.size += extra;
        true
    }

    pub fn first(&self) -> Option<Zval> {
        self.get_cloned(0)
    }

    pub fn last(&self) -> Option<Zval> {
        self.size.checked_sub(1).and_then(|i| self.get_cloned(i))
    }

    pub fn for_each(&self, mut visit: impl FnMut(&Zval)) {
        for i in 0..self.size {
            if let Some(v) = self.get(i) {
                visit(v);
            }
        }
    }

    pub fn pop(&mut self) -> Option<Zval> {
        if self.size == 0 {
            return None;
        }
        self.size -= 1;
        let slot = self.slot(self.size);
        let value = std::mem::replace(&mut self.buf[slot], Zval::Undef).deref();
        self.maybe_shrink();
        Some(value)
    }

    pub fn shift(&mut self) -> Option<Zval> {
        if self.size == 0 {
            return None;
        }
        let value = std::mem::replace(&mut self.buf[self.head], Zval::Undef).deref();
        self.head = (self.head + 1) & self.mask();
        self.size -= 1;
        self.maybe_shrink();
        Some(value)
    }

    pub fn remove(&mut self, index: usize) -> Option<Zval> {
        if index >= self.size {
            return None;
        }
        self.linearize();
        let value = self.buf.remove(index).deref();
        self.buf.push(Zval::Undef);
        self.size -= 1;
        self.maybe_shrink();
        Some(value)
    }

    pub fn set(&mut self, index: usize, value: Zval) -> Option<Zval> {
        if index >= self.size {
            return None;
        }
        let slot = self.slot(index);
        Some(std::mem::replace(&mut self.buf[slot], value))
    }

    pub fn clear(&mut self) -> Vec<Zval> {
        self.take_all()
    }

    pub fn take_all(&mut self) -> Vec<Zval> {
        let mut out = Vec::with_capacity(self.size);
        for i in 0..self.size {
            let slot = (self.head + i) & self.mask();
            out.push(std::mem::replace(&mut self.buf[slot], Zval::Undef));
        }
        self.head = 0;
        self.size = 0;
        self.capacity = MIN_CAPACITY;
        self.buf.clear();
        let _ = try_resize_slots(&mut self.buf, MIN_CAPACITY as usize);
        out
    }

    pub fn reverse(&mut self) {
        self.linearize();
        self.buf[..self.size].reverse();
    }

    pub fn rotate(&mut self, rotations: i64) {
        if self.size == 0 {
            return;
        }
        let k = rotations.rem_euclid(self.size as i64) as usize;
        if k != 0 {
            self.linearize();
            self.buf[..self.size].rotate_left(k);
        }
    }

    pub fn snapshot(&self) -> Vec<Zval> {
        (0..self.size).filter_map(|i| self.get_cloned(i)).collect()
    }

    pub fn replace_values(&mut self, values: Vec<Zval>) -> Vec<Zval> {
        let old = self.take_all();
        for value in values {
            let _ = self.push(value);
        }
        old
    }
}

#[derive(Clone)]
pub(super) struct Bucket {
    pub hash: u32,
    pub key: Zval,
    pub value: Zval,
    next: u32,
    pub deleted: bool,
}

#[derive(Clone)]
pub(super) struct Table {
    pub buckets: Vec<Bucket>,
    lookup: Vec<u32>,
    live_pos: std::collections::VecDeque<usize>,
    next: usize,
    size: usize,
    pub capacity: u32,
    min_deleted: usize,
}

impl Table {
    pub fn new() -> Self {
        Self::with_capacity(MIN_CAPACITY)
    }

    fn with_capacity(capacity: u32) -> Self {
        let capacity = next_capacity(capacity, MIN_CAPACITY);
        Self {
            buckets: Vec::new(),
            lookup: vec![INVALID; capacity as usize],
            live_pos: std::collections::VecDeque::new(),
            next: 0,
            size: 0,
            capacity,
            min_deleted: capacity as usize,
        }
    }

    pub fn len(&self) -> usize {
        self.size
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    fn mask(&self) -> u32 {
        self.capacity.saturating_sub(1)
    }

    fn rehash(&mut self) {
        if self.lookup.len() != self.capacity as usize {
            self.lookup = vec![INVALID; self.capacity as usize];
        } else {
            self.lookup.fill(INVALID);
        }
        self.live_pos.clear();
        for (i, bucket) in self.buckets.iter_mut().enumerate() {
            if bucket.deleted {
                bucket.next = INVALID;
                continue;
            }
            let slot = (bucket.hash & self.capacity.saturating_sub(1)) as usize;
            bucket.next = self.lookup[slot];
            self.lookup[slot] = i as u32;
            self.live_pos.push_back(i);
        }
    }

    fn unlink(&mut self, physical: usize) {
        let hash = self.buckets[physical].hash;
        let slot = (hash & self.mask()) as usize;
        let mut prev = INVALID;
        let mut cur = self.lookup[slot];
        while cur != INVALID {
            let idx = cur as usize;
            let next = self.buckets[idx].next;
            if idx == physical {
                if prev == INVALID {
                    self.lookup[slot] = next;
                } else {
                    self.buckets[prev as usize].next = next;
                }
                self.buckets[physical].next = INVALID;
                return;
            }
            prev = cur;
            cur = next;
        }
    }

    fn pack(&mut self) {
        if self.size == self.next {
            return;
        }
        self.buckets.retain(|b| !b.deleted);
        self.next = self.buckets.len();
        self.min_deleted = self.capacity as usize;
        self.rehash();
    }

    fn maybe_shrink(&mut self) {
        if (self.size as u32) <= self.capacity / 4 && self.capacity / 2 >= MIN_CAPACITY {
            self.pack();
            self.capacity /= 2;
            self.buckets.shrink_to(self.capacity as usize);
            self.rehash();
        }
    }

    fn grow_if_needed(&mut self) -> bool {
        if (self.next as u32) < self.capacity {
            return true;
        }
        if self.size < self.next {
            self.pack();
            if (self.next as u32) < self.capacity {
                return true;
            }
        }
        let next = self.capacity.saturating_mul(2).max(MIN_CAPACITY);
        if !allow_slots(next as usize) {
            return false;
        }
        if self
            .buckets
            .try_reserve(next as usize - self.buckets.len())
            .is_err()
        {
            return false;
        }
        self.capacity = next;
        self.rehash();
        true
    }

    pub fn allocate(&mut self, capacity: u32) -> bool {
        let capacity = next_capacity(capacity, MIN_CAPACITY);
        if capacity <= self.capacity {
            return true;
        }
        if !allow_slots(capacity as usize) {
            return false;
        }
        if self
            .buckets
            .try_reserve(capacity as usize - self.buckets.len())
            .is_err()
        {
            return false;
        }
        self.capacity = capacity;
        self.rehash();
        true
    }

    pub fn clear(&mut self) -> Vec<Zval> {
        let mut dropped = Vec::with_capacity(self.size.saturating_mul(2));
        for bucket in self.buckets.drain(..) {
            if !bucket.deleted {
                dropped.push(bucket.key);
                dropped.push(bucket.value);
            }
        }
        self.lookup = vec![INVALID; MIN_CAPACITY as usize];
        self.live_pos.clear();
        self.next = 0;
        self.size = 0;
        self.capacity = MIN_CAPACITY;
        self.min_deleted = MIN_CAPACITY as usize;
        dropped
    }

    pub fn reverse(&mut self) {
        self.pack();
        self.buckets.reverse();
        self.rehash();
    }

    fn live_bucket(&self, pos: usize) -> Option<&Bucket> {
        self.live_pos.get(pos).and_then(|&i| self.buckets.get(i))
    }

    pub fn get_at(&self, pos: usize) -> Option<(Zval, Zval)> {
        self.live_bucket(pos)
            .map(|b| (clone_value(&b.key), clone_value(&b.value)))
    }

    pub fn value_at_physical(&self, physical: usize) -> Option<Zval> {
        self.buckets
            .get(physical)
            .filter(|b| !b.deleted)
            .map(|b| clone_value(&b.value))
    }

    pub fn keys(&self) -> Vec<Zval> {
        self.buckets
            .iter()
            .filter(|b| !b.deleted)
            .map(|b| clone_value(&b.key))
            .collect()
    }

    pub fn values(&self) -> Vec<Zval> {
        self.buckets
            .iter()
            .filter(|b| !b.deleted)
            .map(|b| clone_value(&b.value))
            .collect()
    }

    pub fn pairs(&self) -> Vec<(Zval, Zval)> {
        self.buckets
            .iter()
            .filter(|b| !b.deleted)
            .map(|b| (clone_value(&b.key), clone_value(&b.value)))
            .collect()
    }

    /// Find a key accepted by `plain_hash`. Only a stored key of the same
    /// type can be identical, so no comparison needs the VM.
    /// Whether one more entry fits without growing.
    pub fn has_room(&self) -> bool {
        (self.next as u32) < self.capacity
    }

    pub fn find_plain(&self, hash: u32, key: &Zval) -> Option<usize> {
        let mut cur = self.lookup[(hash & self.mask()) as usize];
        while cur != INVALID {
            let physical = cur as usize;
            let bucket = &self.buckets[physical];
            if !bucket.deleted && bucket.hash == hash {
                let same = match (&bucket.key, key) {
                    (Zval::Long(a), Zval::Long(b)) => a == b,
                    (Zval::Str(a), Zval::Str(b)) => a == b,
                    (Zval::Double(a), Zval::Double(b)) => a == b,
                    (Zval::Bool(a), Zval::Bool(b)) => a == b,
                    (Zval::Null | Zval::Undef, Zval::Null) => true,
                    _ => false,
                };
                if same {
                    return Some(physical);
                }
            }
            cur = bucket.next;
        }
        None
    }

    pub fn candidate_keys(&self, hash: u32) -> Vec<(usize, Zval)> {
        let mut out = Vec::new();
        let mut cur = self.lookup[(hash & self.mask()) as usize];
        while cur != INVALID {
            let physical = cur as usize;
            let bucket = &self.buckets[physical];
            if !bucket.deleted && bucket.hash == hash {
                out.push((physical, clone_value(&bucket.key)));
            }
            cur = bucket.next;
        }
        out
    }

    fn physical_of_live(&self, live: usize) -> Option<usize> {
        self.live_pos.get(live).copied()
    }

    pub fn value_ref_at_physical(&mut self, physical: usize) -> Option<Zval> {
        self.buckets
            .get_mut(physical)
            .filter(|b| !b.deleted)
            .map(|b| make_ref(&mut b.value))
    }

    pub fn set_value_at(&mut self, live: usize, value: Zval) -> Option<Zval> {
        let physical = self.physical_of_live(live)?;
        Some(std::mem::replace(&mut self.buckets[physical].value, value))
    }

    pub fn put_at(
        &mut self,
        live: Option<usize>,
        hash: u32,
        key: Zval,
        value: Zval,
    ) -> Result<Option<Zval>, (Zval, Zval)> {
        if let Some(physical) = live
            && let Some(bucket) = self.buckets.get_mut(physical)
            && !bucket.deleted
        {
            let old = std::mem::replace(&mut bucket.value, value);
            return Ok(Some(old));
        }
        if !self.grow_if_needed() {
            return Err((key, value));
        }
        let index = self.buckets.len() as u32;
        let slot = (hash & self.mask()) as usize;
        let next = self.lookup[slot];
        self.buckets.push(Bucket {
            hash,
            key,
            value,
            next,
            deleted: false,
        });
        self.lookup[slot] = index;
        self.live_pos.push_back(index as usize);
        self.next += 1;
        self.size += 1;
        Ok(None)
    }

    pub fn remove_physical(&mut self, physical: usize) -> Option<(Zval, Zval)> {
        if self.buckets.get(physical).is_none_or(|b| b.deleted) {
            return None;
        }
        // Live positions stay in ascending physical order.
        let live = self.live_pos.binary_search(&physical).ok()?;
        self.unlink(physical);
        self.live_pos.remove(live);
        let bucket = &mut self.buckets[physical];
        bucket.deleted = true;
        let key = std::mem::replace(&mut bucket.key, Zval::Undef);
        let value = std::mem::replace(&mut bucket.value, Zval::Undef);
        if physical < self.min_deleted {
            self.min_deleted = physical;
        }
        self.size -= 1;
        self.maybe_shrink();
        Some((key, value))
    }

    pub fn put(&mut self, live: Option<usize>, hash: u32, key: Zval, value: Zval) {
        match self.put_at(live, hash, key, value) {
            Ok(Some(old)) => drop(old),
            Ok(None) => {}
            Err((key, value)) => {
                drop(key);
                drop(value);
            }
        }
    }

    pub fn replace_live(&mut self, pairs: Vec<(u32, Zval, Zval)>) -> Vec<Zval> {
        let dropped = self.clear();
        for (hash, key, value) in pairs {
            let _ = self.put_at(None, hash, key, value);
        }
        dropped
    }
}

#[derive(Clone)]
pub(super) struct Heap {
    pub nodes: Vec<Zval>,
    pub capacity: u32,
}

impl Heap {
    pub fn new() -> Self {
        Self {
            nodes: Vec::new(),
            capacity: MIN_CAPACITY,
        }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn allocate(&mut self, capacity: u32) -> bool {
        let capacity = next_capacity(capacity, MIN_CAPACITY);
        if capacity <= self.capacity {
            return true;
        }
        if !allow_slots(capacity as usize) {
            return false;
        }
        if self
            .nodes
            .try_reserve(capacity as usize - self.nodes.len())
            .is_err()
        {
            return false;
        }
        self.capacity = capacity;
        true
    }

    pub fn ensure_insert_capacity(&mut self) -> bool {
        if self.nodes.len() as u32 >= self.capacity {
            self.allocate(self.capacity.saturating_mul(2).max(MIN_CAPACITY))
        } else {
            true
        }
    }

    pub fn shrink_if_needed(&mut self) {
        if (self.nodes.len() as u32) <= self.capacity / 4 && self.capacity / 2 >= MIN_CAPACITY {
            self.capacity /= 2;
            self.nodes.shrink_to(self.capacity as usize);
        }
    }

    pub fn clear(&mut self) -> Vec<Zval> {
        let old = std::mem::take(&mut self.nodes);
        self.capacity = MIN_CAPACITY;
        old
    }

    fn long_at(&self, i: usize) -> Option<i64> {
        match self.nodes.get(i)? {
            Zval::Long(n) => Some(*n),
            _ => None,
        }
    }

    /// Insert an integer when every node on its path is an integer.
    /// Mirrors `heap_push_one`; returns false without changes otherwise.
    pub fn push_long(&mut self, value: i64) -> bool {
        if self.nodes.len() >= self.capacity as usize {
            return false;
        }
        let mut target = self.nodes.len();
        while target > 0 {
            let parent = (target - 1) / 2;
            let Some(above) = self.long_at(parent) else {
                return false;
            };
            if value <= above {
                break;
            }
            target = parent;
        }
        let mut i = self.nodes.len();
        self.nodes.push(Zval::Long(value));
        while i > target {
            let parent = (i - 1) / 2;
            self.nodes.swap(i, parent);
            i = parent;
        }
        true
    }

    /// Remove the top integer when every compared node is an integer.
    /// Mirrors `heap_pop_one`; returns `None` without changes otherwise.
    pub fn pop_long(&mut self) -> Option<Zval> {
        let top = self.long_at(0)?;
        let n = self.nodes.len() - 1;
        let mut path = [0usize; 64];
        let mut steps = 0;
        if n > 0 {
            let bottom = self.long_at(n)?;
            let mut i = 0;
            while i < n / 2 {
                let left = i * 2 + 1;
                let mut best = left;
                let mut child = self.long_at(left)?;
                if left + 1 < n {
                    let right = self.long_at(left + 1)?;
                    if child < right {
                        best = left + 1;
                        child = right;
                    }
                }
                if bottom >= child {
                    break;
                }
                path[steps] = best;
                steps += 1;
                i = best;
            }
        }
        let last = self.nodes.pop()?;
        if n > 0 {
            self.nodes[0] = last;
        }
        self.shrink_if_needed();
        let mut i = 0;
        for &next in &path[..steps] {
            self.nodes.swap(i, next);
            i = next;
        }
        Some(Zval::Long(top))
    }

    pub fn peek(&self) -> Option<Zval> {
        self.nodes.first().map(clone_value)
    }
}

pub(super) fn normalize_slice(index: i64, length: Option<i64>, size: i64) -> (usize, usize) {
    if size == 0 || index >= size {
        return (0, 0);
    }
    let mut idx = index;
    if idx < 0 {
        idx = size.saturating_add(idx).max(0);
    }
    let mut len = length.unwrap_or(size);
    if length.is_some() && len < 0 {
        len = size.saturating_add(len).saturating_sub(idx).max(0);
    }
    if idx.saturating_add(len) > size {
        len = size.saturating_sub(idx).max(0);
    }
    (idx as usize, len as usize)
}
