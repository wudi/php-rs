//! PHP values: `zend_types.h` semantics.
//!
//! Strings are byte strings. Arrays are insertion-ordered hashes with a
//! packed fast path. `&` references are explicit `Ref` boxes mirroring
//! `zend_reference`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub type Str = Vec<u8>;

/// A PHP value.
#[derive(Clone, Debug)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Rc<PhpStr>),
    Array(Rc<PhpArray>),
    Object(Rc<ObjRef>),
    /// Anonymous function with captured variables.
    Closure(Rc<ClosureVal>),
    /// A suspended generator (opaque to php-vm; interp owns the state).
    Generator(Rc<RefCell<GeneratorState>>),
    /// An enum case instance.
    EnumCase(Rc<EnumCaseVal>),

    /// A `&$var` reference.
    Ref(Rc<RefCell<Value>>),
}

/// Shared string with an interned hash (lazy, computed once).
#[derive(Debug, Clone)]
pub struct PhpStr {
    pub bytes: Str,
    hash: std::cell::Cell<u32>,
}

impl PhpStr {
    pub fn new(bytes: Str) -> Rc<Self> {
        Rc::new(PhpStr { bytes, hash: std::cell::Cell::new(0) })
    }

    pub fn hash(&self) -> u32 {
        let h = self.hash.get();
        if h != 0 {
            return h;
        }
        let h = hash_str(&self.bytes) | 1; // never 0
        self.hash.set(h);
        h
    }

    pub fn as_str(&self) -> &str {
        // PHP strings are bytes; for diagnostics only
        std::str::from_utf8(&self.bytes).unwrap_or("")
    }
}

/// djb2-ish string hash (PHP's actual one is djb2 variant; close enough
/// until we need exact collision behaviour).
fn hash_str(bytes: &[u8]) -> u32 {
    let mut h: u32 = 5381;
    for &b in bytes {
        h = h.wrapping_mul(33).wrapping_add(b as u32);
    }
    h
}

/// An enum case: owning enum class, case name, backing value.
#[derive(Debug)]
pub struct EnumCaseVal {
    pub enum_name: String,
    pub name: String,
    pub value: Value,
}

/// Generator resume state. `id` keys the interp's generator-frame table.
#[derive(Debug)]
pub struct GeneratorState {
    pub done: bool,
    pub id: u64,
    /// Auto-incrementing key counter for keyless yields.
    pub key_counter: i64,
}

/// A closure: userland function + captured variables.
pub struct ClosureVal {
    /// Unique compile-time id (key into the compiler's closure table).
    pub id: u64,
    /// Captured variable values by name.
    pub bound: std::cell::RefCell<std::collections::HashMap<String, Value>>,
}

impl std::fmt::Debug for ClosureVal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClosureVal").field("id", &self.id).finish()
    }
}

pub struct ObjRef {
    pub class: Rc<str>,
    /// Object handle number (var_dump/print_r decoration).
    pub handle: u64,
    /// Declared + dynamic properties, insertion-ordered.
    pub props: RefCell<PhpArray>,
}

impl std::fmt::Debug for ObjRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObjRef").field("class", &self.class).finish()
    }
}

impl Value {
    /// Attach a generator frame id to a fresh Generator value.
    pub fn with_gen_id(self, id: u64) -> Value {
        if let Value::Generator(g) = &self {
            g.borrow_mut().id = id;
        }
        self
    }

    /// The generator frame id.
    pub fn gen_id(&self) -> u64 {
        if let Value::Generator(g) = self {
            g.borrow().id
        } else {
            u64::MAX
        }
    }

    pub fn str(bytes: impl Into<Str>) -> Value {
        Value::Str(PhpStr::new(bytes.into()))
    }

    /// zend_types.h `Z_TYPE_FLAGS` classification.
    pub fn is_ref(&self) -> bool {
        matches!(self, Value::Ref(_))
    }

    /// Dereference `Ref` boxes (ZVAL_DEREF).
    pub fn deref_mut(&mut self) -> &mut Value {
        if let Value::Ref(r) = self {
            // may need reborrowing; take a clone out of the cell
            let v = std::mem::replace(&mut *r.borrow_mut(), Value::Null);
            *self = v;
            match self {
                Value::Ref(_) => self.deref_mut(),
                v => v,
            }
        } else {
            self
        }
    }

    pub fn deref_clone(&self) -> Value {
        match self {
            Value::Ref(r) => r.borrow().deref_clone(),
            v => v.clone(),
        }
    }

    /// PHP 8 comparison: `==` on scalars per zend_operators.c.
    pub fn loose_eq(&self, other: &Value) -> bool {
        use Value::*;
        let (a, b) = (self.deref_clone(), other.deref_clone());
        let (a, b) = (&a, &b);
        match (a, b) {
            (Null, Null) => true,
            (Null, _) => b.is_falsy(),
            (_, Null) => a.is_falsy(),
            (Bool(x), Bool(y)) => x == y,
            (Bool(x), _) => *x == b.is_falsy(),
            (_, Bool(y)) => a.is_falsy() == *y,
            (Int(x), Int(y)) => x == y,
            (Int(x), Float(y)) => (*x as f64) == *y,
            (Float(x), Int(y)) => *x == (*y as f64),
            (Float(x), Float(y)) => x == y,
            (Str(x), Str(y)) => {
                // numeric-string comparison rules
                match (num_str(&x.bytes), num_str(&y.bytes)) {
                    (Some(nx), Some(ny)) => num_eq(&nx, &ny),
                    _ => x.bytes == y.bytes,
                }
            }
            (Str(x), Int(y)) => match num_str(&x.bytes) {
                Some(nx) => num_eq(&nx, &Num::Int(*y)),
                None => false,
            },
            (Int(x), Str(y)) => match num_str(&y.bytes) {
                Some(ny) => num_eq(&Num::Int(*x), &ny),
                None => false,
            },
            (Str(x), Float(y)) => match num_str(&x.bytes) {
                Some(nx) => num_eq(&nx, &Num::Float(*y)),
                None => false,
            },
            (Float(x), Str(y)) => match num_str(&y.bytes) {
                Some(ny) => num_eq(&Num::Float(*x), &ny),
                None => false,
            },
            (Array(_), Array(_)) => {
                // element-wise == — implemented with the array module
                array_loose_eq(a, b)
            }
            (Object(x), Object(y)) => {
                // standard compare handler: same class + same props (loose)
                if x.class != y.class {
                    return false;
                }
                let (px, py) = (x.props.borrow(), y.props.borrow());
                if px.len() != py.len() {
                    return false;
                }
                px.iter().all(|(k, v)| match py.get(&k.clone()) {
                    Some(w) => v.loose_eq(w),
                    None => false,
                })
            }
            _ => false,
        }
    }

    /// Truthiness (zend_operators.c `zend_is_true`).
    pub fn is_falsy(&self) -> bool {
        match self {
            Value::Null => true,
            Value::Bool(b) => !*b,
            Value::Int(i) => *i == 0,
            Value::Float(f) => *f == 0.0,
            Value::Str(s) => s.bytes.is_empty() || s.bytes == b"0",
            Value::Array(a) => a.len() == 0,
            Value::Object(_) | Value::Closure(_) | Value::Generator(_) | Value::EnumCase(_) => false,
            Value::Ref(_) => unreachable!(),
        }
    }
}

/// Numeric-string classification (`is_numeric`): integer, float, leading.
pub enum Num {
    Int(i64),
    Float(f64),
}

/// Numeric string detection following `zend_parse_str_to_zval`'s rules.
pub fn num_str(b: &[u8]) -> Option<Num> {
    if b.is_empty() {
        return None;
    }
    let s = std::str::from_utf8(b).ok()?;
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(v) = t.parse::<i64>() {
        return Some(Num::Int(v));
    }
    // float: only digits/e/E/+/-/., and at least one digit
    if t.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-')) {
        if let Ok(v) = t.parse::<f64>() {
            return Some(Num::Float(v));
        }
    }
    None
}

fn num_eq(a: &Num, b: &Num) -> bool {
    match (a, b) {
        (Num::Int(x), Num::Int(y)) => x == y,
        (Num::Float(x), Num::Float(y)) => x == y,
        (Num::Int(x), Num::Float(y)) => (*x as f64) == *y,
        (Num::Float(x), Num::Int(y)) => *x == (*y as f64),
    }
}

fn array_loose_eq(a: &Value, b: &Value) -> bool {
    let (Value::Array(x), Value::Array(y)) = (a, b) else { return false };
    if x.len() != y.len() {
        return false;
    }
    // same key set and loosely-equal values
    for (k, v) in x.iter() {
        if let Some(w) = y.get(&k) {
            if !v.loose_eq(w) {
                return false;
            }
        } else {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// arrays
// ---------------------------------------------------------------------------

/// An array key: integers or byte strings (numeric strings normalise to ints).
#[derive(Clone, Debug)]
pub enum Key {
    Int(i64),
    Str(Rc<PhpStr>),
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Key::Int(a), Key::Int(b)) => a == b,
            // numeric strings normalise at construction; compare bytes
            (Key::Str(a), Key::Str(b)) => a.bytes == b.bytes,
            _ => false,
        }
    }
}

impl Eq for Key {}

impl std::hash::Hash for Key {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            Key::Int(i) => i.hash(state),
            Key::Str(s) => s.bytes.hash(state),
        }
    }
}

/// Insertion-ordered map with packed fast path (`zend_hash`).
#[derive(Debug)]
pub struct PhpArray {
    /// Packed values 0..n when `hash.is_none()`.
    packed: Vec<Value>,
    hash: Option<HashMap<Key, usize>>,
    /// Insertion order for the hash path.
    order: Vec<Option<(Key, Value)>>,
    /// next_index for integer keys (nNextFreeElement).
    next_free: i64,
    len: usize,
}

impl Clone for PhpArray {
    fn clone(&self) -> Self {
        PhpArray {
            packed: self.packed.clone(),
            hash: self.hash.as_ref().map(|h| h.clone()),
            order: self.order.clone(),
            next_free: self.next_free,
            len: self.len,
        }
    }
}

impl PhpArray {
    pub fn new() -> PhpArray {
        PhpArray { packed: Vec::new(), hash: None, order: Vec::new(), next_free: 0, len: 0 }
    }

    pub fn packed(values: Vec<Value>) -> Rc<PhpArray> {
        let next_free = values.len() as i64;
        Rc::new(PhpArray {
            packed: values,
            hash: None,
            order: Vec::new(),
            next_free,
            len: next_free as usize,
        })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Next auto-index for `[]` appends (nNextFreeElement).
    pub fn next_index(&self) -> i64 {
        self.next_free
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn to_hash(&mut self) {
        if self.hash.is_some() {
            return;
        }
        let mut hash = HashMap::new();
        let mut order = Vec::with_capacity(self.packed.len());
        for (i, v) in std::mem::take(&mut self.packed).into_iter().enumerate() {
            let key = Key::Int(i as i64);
            hash.insert(key.clone(), order.len());
            order.push(Some((key, v)));
        }
        self.hash = Some(hash);
        self.order = order;
    }

    pub fn get(&self, key: &Key) -> Option<&Value> {
        match (&self.hash, key) {
            (None, Key::Int(i)) => {
                if *i >= 0 && (*i as usize) < self.packed.len() {
                    self.packed.get(*i as usize)
                } else {
                    None
                }
            }
            (Some(h), k) => h.get(k).and_then(|&i| self.order[i].as_ref().map(|(_, v)| v)),
            (None, Key::Str(_)) => None,
        }
    }

    pub fn get_mut(&mut self, key: &Key) -> Option<&mut Value> {
        self.to_hash();
        let idx = self.hash.as_ref().unwrap().get(key).copied();
        match idx {
            Some(i) => self.order[i].as_mut().map(|(_, v)| v),
            None => None,
        }
    }

    /// Insert/overwrite. Returns nothing; emulates `zend_hash_update`/`_next_index_insert`.
    pub fn insert(&mut self, key: Key, value: Value) {
        self.to_hash();
        let hash = self.hash.as_mut().unwrap();
        if let Some(&i) = hash.get(&key) {
            if let Some(slot) = self.order[i].as_mut() {
                slot.1 = value;
            }
            return;
        }
        hash.insert(key.clone(), self.order.len());
        if let Key::Int(i) = &key {
            if *i >= self.next_free {
                self.next_free = *i + 1;
            }
        }
        self.order.push(Some((key, value)));
        self.len += 1;
    }

    pub fn push(&mut self, value: Value) {
        if self.hash.is_none() {
            self.packed.push(value);
            self.next_free = self.packed.len() as i64;
            self.len = self.packed.len();
            return;
        }
        let key = Key::Int(self.next_free);
        self.insert(key, value);
    }

    pub fn unset(&mut self, key: &Key) {
        self.to_hash();
        let Some(hash) = self.hash.as_mut() else { return };
        if let Some(i) = hash.remove(key) {
            self.order[i] = None;
            self.len -= 1;
        }
    }

    /// Iterate in insertion order, skipping tombstones.
    pub fn iter(&self) -> impl Iterator<Item = (Key, &Value)> {
        self.iter_all().filter_map(|e| e)
    }

    fn iter_all(&self) -> impl Iterator<Item = Option<(Key, &Value)>> {
        let packed_iter = self
            .packed
            .iter()
            .enumerate()
            .map(|(i, v)| Some((Key::Int(i as i64), v)))
            .collect::<Vec<_>>();
        let order_iter = self.order.iter().map(|slot| slot.as_ref().map(|(k, v)| (k.clone(), v)));
        if self.hash.is_none() {
            packed_iter.into_iter().collect::<Vec<_>>().into_iter()
        } else {
            let _ = packed_iter;
            order_iter.collect::<Vec<_>>().into_iter()
        }
    }
}
