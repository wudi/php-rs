//! ext/pcre (`php_pcre.c`) on top of PCRE2: pattern parsing with delimiters
//! and modifiers, the compiled-regex cache, and the preg_* functions.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use pcre2_sys::*;

use super::string::cached_bytes_equal;
use super::{arg, has_arg};
use crate::array::{FastIndexMap, Key, ZArray};
use crate::byte_buffer::ByteBuffer;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZRef, ZStr, Zval};

const PREG_PATTERN_ORDER: i64 = 1;
const PREG_SET_ORDER: i64 = 2;
const PREG_OFFSET_CAPTURE: i64 = 1 << 8;
const PREG_UNMATCHED_AS_NULL: i64 = 1 << 9;
const PREG_SPLIT_NO_EMPTY: i64 = 1 << 0;
const PREG_SPLIT_DELIM_CAPTURE: i64 = 1 << 1;
const PREG_SPLIT_OFFSET_CAPTURE: i64 = 1 << 2;
const PREG_GREP_INVERT: i64 = 1 << 0;

pub(super) const PHP_PCRE_NO_ERROR: i64 = 0;
const PHP_PCRE_INTERNAL_ERROR: i64 = 1;
const PHP_PCRE_BACKTRACK_LIMIT_ERROR: i64 = 2;
const PHP_PCRE_RECURSION_LIMIT_ERROR: i64 = 3;
const PHP_PCRE_BAD_UTF8_ERROR: i64 = 4;
const PHP_PCRE_BAD_UTF8_OFFSET_ERROR: i64 = 5;
const PHP_PCRE_JIT_STACKLIMIT_ERROR: i64 = 6;

const PCRE_CACHE_SIZE: usize = 4096;
const PCRE_JIT_STACK_MIN_SIZE: usize = 32 * 1024;
const PCRE_JIT_STACK_MAX_SIZE: usize = 192 * 1024;

/// `pcre_cache_entry`.
pub struct Pce {
    // Framed matches only borrow the compiled pattern. A weak identity
    // lets them populate the same cache without keeping native code alive.
    identity: std::rc::Weak<Pce>,
    re: *mut pcre2_code_8,
    jit: bool,
    compile_options: u32,
    capture_count: u32,
    name_count: u32,
    byte_class: Option<Box<ByteClass>>,
    byte_predicates: OnceCell<Box<[Cell<Option<bool>>; 256]>>,
    subpats_table: OnceCell<CaptureNames>,
    cached_md: Cell<(*mut pcre2_match_data_8, usize)>,
}

struct CaptureNames {
    groups: Vec<Option<ZStr>>,
    count: usize,
}

impl CaptureNames {
    // Only a trailing run of omitted captures can change the bucket count.
    fn published(&self, len: usize) -> usize {
        if len == self.groups.len() {
            self.count
        } else {
            self.groups[..len].iter().flatten().count()
        }
    }
}

impl Drop for Pce {
    fn drop(&mut self) {
        let (md, _) = self.cached_md.get();
        if !md.is_null() {
            unsafe { pcre2_match_data_free_8(md) };
        }
        unsafe { pcre2_code_free_8(self.re) }
    }
}

impl Pce {
    fn utf(&self) -> bool {
        self.compile_options & PCRE2_UTF != 0
    }

    #[inline]
    fn match_options(&self, subject: &[u8]) -> u32 {
        if !self.utf() {
            return PCRE2_NO_UTF_CHECK;
        }
        // Overlapping end loads cover every byte at these widths.
        // Larger subjects still require a full scan of the interior.
        let ascii = match subject.len() {
            4..=7 => subject_word(subject) & 0x8080_8080_8080_8080 == 0,
            8..=16 => {
                let [first, last] = subject_ends(subject);
                (first | last) & 0x8080_8080_8080_8080 == 0
            }
            17..=32 => {
                let first = u128::from_ne_bytes(*subject.first_chunk().unwrap());
                let last = u128::from_ne_bytes(*subject.last_chunk().unwrap());
                (first | last) & u128::from_ne_bytes([0x80; 16]) == 0
            }
            _ => subject.is_ascii(),
        };
        if ascii { PCRE2_NO_UTF_CHECK } else { 0 }
    }

    /// `ensure_subpats_table`: group number -> name.
    fn subpats_table(&self) -> &CaptureNames {
        self.subpats_table.get_or_init(|| self.read_subpat_names())
    }

    // Names are immutable for the lifetime of the compiled pattern. Even
    // recursive callbacks can borrow them while building fresh match arrays.
    #[inline(never)]
    fn read_subpat_names(&self) -> CaptureNames {
        let n = self.capture_count as usize + 1;
        let mut names: Vec<Option<ZStr>> = vec![None; n];
        unsafe {
            let mut table: *const u8 = std::ptr::null();
            let mut size: u32 = 0;
            pcre2_pattern_info_8(
                self.re,
                PCRE2_INFO_NAMETABLE,
                &mut table as *mut _ as *mut libc::c_void,
            );
            pcre2_pattern_info_8(
                self.re,
                PCRE2_INFO_NAMEENTRYSIZE,
                &mut size as *mut _ as *mut libc::c_void,
            );
            for i in 0..self.name_count as usize {
                let e = table.add(i * size as usize);
                let idx = (*e as usize) * 0x100 + *e.add(1) as usize;
                let name = std::ffi::CStr::from_ptr(e.add(2) as *const libc::c_char);
                if idx < n {
                    names[idx] = Some(ZStr::from_slice(name.to_bytes()));
                }
            }
        }
        CaptureNames {
            count: names.iter().flatten().count(),
            groups: names,
        }
    }

    /// `calculate_unit_length`.
    fn unit_len(&self, s: &[u8], at: usize) -> usize {
        if self.utf() {
            let mut e = at + 1;
            while e < s.len() && s[e] & 0xC0 == 0x80 {
                e += 1;
            }
            e - at
        } else {
            1
        }
    }
}

type MatchLimits = (u32, u32, bool);

/// For a single repeated byte class between absolute anchors, every
/// successful subject proves membership of each of its bytes. A permutation
/// or combination of those bytes follows the same successful path at a
/// previously matched length. Leave all other searches to PCRE2.
struct ByteClass {
    members: [Cell<bool>; 256],
    // One exact success per length covered by two overlapping words.
    // The corresponding lengths bit guards both initialization and limits.
    short_examples: [Cell<u64>; 4],
    examples: [Cell<[u64; 2]>; 9],
    // Longer subjects can reuse individual proven blocks. Group by block
    // count so that every slot read has been initialized by a success.
    blocks: [[Cell<[u8; 16]>; 4]; 3],
    lengths: Cell<u64>,
    limits_rev: Cell<u64>,
}

impl ByteClass {
    fn recognize(pattern: &[u8], options: u32) -> Option<Box<Self>> {
        if options & !PCRE2_DOLLAR_ENDONLY != 0 {
            return None;
        }
        let body = pattern
            .strip_prefix(b"^[")
            .or_else(|| pattern.strip_prefix(br"\A["))?;
        let body = match body {
            [body @ .., b'$'] if options & PCRE2_DOLLAR_ENDONLY != 0 => body,
            _ => body.strip_suffix(br"\z")?,
        };
        let [class @ .., b']', b'+' | b'*'] = body else {
            return None;
        };
        // Exclude nested classes, quoted sections and any early closing
        // bracket. PCRE2 alone interprets ranges, negation and byte values.
        let mut class = class;
        loop {
            class = match class {
                [b'\\', b'x', a, b, rest @ ..]
                    if a.is_ascii_hexdigit() && b.is_ascii_hexdigit() =>
                {
                    rest
                }
                [b'\\' | b'[' | b']', ..] => return None,
                [_, rest @ ..] => rest,
                [] => break,
            };
        }
        let _metadata = crate::mem::pause();
        Some(Box::new(Self {
            members: [const { Cell::new(false) }; 256],
            short_examples: [const { Cell::new(0) }; 4],
            examples: [const { Cell::new([0; 2]) }; 9],
            blocks: [const { [const { Cell::new([0; 16]) }; 4] }; 3],
            lengths: Cell::new(0),
            limits_rev: Cell::new(0),
        }))
    }

    #[inline]
    fn accepts(&self, subject: &[u8], limits_rev: u64) -> bool {
        if self.limits_rev.get() != limits_rev || self.lengths.get() & (1 << subject.len()) == 0 {
            return false;
        }
        match subject.len() {
            8..=16 => {
                let example = &self.examples[subject.len() - 8];
                let ends = subject_ends(subject);
                example.get() == ends || self.update_example(example, ends, subject)
            }
            4..=7 => {
                let example = &self.short_examples[subject.len() - 4];
                let word = subject_word(subject);
                example.get() == word || self.update_example(example, word, subject)
            }
            0..=3 => self.known_bytes(subject),
            _ => self.check_blocks(subject, |saved, block| {
                saved.get() == *block || self.update_block(saved, block)
            }),
        }
    }

    #[inline(never)]
    fn update_example<T>(&self, example: &Cell<T>, ends: T, subject: &[u8]) -> bool {
        if !self.known_bytes(subject) {
            return false;
        }
        example.set(ends);
        true
    }

    // A changed block is uncommon. Check just the differing span of each
    // word, leaving the unchanged blocks on the comparison-only path.
    #[inline(never)]
    fn update_block(&self, saved: &Cell<[u8; 16]>, block: &[u8; 16]) -> bool {
        let previous = saved.get();
        let old = previous.as_chunks::<8>().0;
        let new = block.as_chunks::<8>().0;
        for (a, b) in old.iter().zip(new) {
            let diff = u64::from_le_bytes(*a) ^ u64::from_le_bytes(*b);
            if diff != 0 {
                let first = diff.trailing_zeros() as usize / 8;
                let end = b.len() - diff.leading_zeros() as usize / 8;
                if !self.known_bytes(&b[first..end]) {
                    return false;
                }
            }
        }
        saved.set(*block);
        true
    }

    // Cover 17..63 bytes with two to four full blocks. Each block
    // is a proof on its own even if a later one fails.
    #[inline]
    fn check_blocks(
        &self,
        subject: &[u8],
        check: impl Fn(&Cell<[u8; 16]>, &[u8; 16]) -> bool,
    ) -> bool {
        debug_assert!((17..64).contains(&subject.len()));
        // Align full blocks from the end so only the first 16 bytes can
        // overlap. Edits beyond that prefix update a single block per byte.
        let [first, second, third, last] = &self.blocks[(subject.len() - 17) / 16];
        let (_, suffix) = subject.as_rchunks::<16>();
        let n = suffix.len();
        check(first, subject.first_chunk().unwrap())
            && check(last, &suffix[n - 1])
            && (subject.len() <= 32 || check(third, &suffix[n - 2]))
            && (subject.len() <= 48 || check(second, &suffix[n - 3]))
    }

    #[inline]
    fn known_bytes(&self, subject: &[u8]) -> bool {
        // Independent table loads avoid a variable shift and branch per byte.
        let known = |b: u8| self.members[usize::from(b)].get();
        let (groups, tail) = subject.as_chunks::<4>();
        groups
            .iter()
            .all(|&[a, b, c, d]| known(a) & known(b) & known(c) & known(d))
            && tail.iter().copied().all(known)
    }

    fn remember(&self, subject: &[u8], limits_rev: u64) {
        // Limits affect execution, but never change class membership.
        // Repopulate every block before enabling a length under new limits.
        if self.limits_rev.replace(limits_rev) != limits_rev {
            self.lengths.set(0);
        }
        for &b in subject {
            self.members[usize::from(b)].set(true);
        }
        if (4..=7).contains(&subject.len()) {
            self.short_examples[subject.len() - 4].set(subject_word(subject));
        } else if (8..=16).contains(&subject.len()) {
            self.examples[subject.len() - 8].set(subject_ends(subject));
        } else if subject.len() > 16 {
            self.check_blocks(subject, |saved, block| {
                saved.set(*block);
                true
            });
        }
        self.lengths.set(self.lengths.get() | (1 << subject.len()));
    }
}

// Store bytes and native offsets only. Even a cache hit builds fresh PHP
// captures with the current flags, without retaining strings or arrays.
pub(crate) const SHORT_SUBJECT: usize = 64;
// Keep the callback transform scratch buffer independent of the cache key.
const CACHED_SUBJECT: usize = 128;
const CACHED_PREFIX: usize = CACHED_SUBJECT - INLINE_SUBJECT;
const SHORT_OFFSETS: usize = 8;
const SHORT_MATCH_SLOTS: usize = 512;
const MATCH_WAYS: usize = 4;
const MATCH_SETS: usize = SHORT_MATCH_SLOTS / MATCH_WAYS;
const _: () = assert!(MATCH_SETS.is_power_of_two() && SHORT_MATCH_SLOTS <= u16::MAX as usize);
const _: () = assert!(MATCH_WAYS <= u8::MAX as usize);
const _: () = assert!(CACHED_SUBJECT < u8::MAX as usize);
const _: () = assert!(SHORT_OFFSETS <= u8::MAX as usize);

#[derive(Clone, Copy)]
enum ShortResult {
    Miss,
    // A predicate success includes any required anchored nonempty retry.
    Matched,
    // Complete, nonempty, unmarked whole-match runs. These offsets
    // describe successive matches, never subgroups of a single match.
    Spans {
        offsets: [[u8; 2]; SHORT_OFFSETS / 2],
        len: u8,
    },
    Captures(ShortCaptures),
}

impl ShortResult {
    // A complete run is also the first search's entire capture vector
    // only for a pattern without subgroups. Keep the run in the cache.
    fn for_captures(self, pce: &Pce) -> Self {
        match self {
            Self::Spans { offsets, .. } if pce.capture_count == 0 => {
                let mut hit = ShortCaptures {
                    offsets: [0; SHORT_OFFSETS],
                    len: 2,
                };
                hit.offsets[..2].copy_from_slice(&offsets[0]);
                Self::Captures(hit)
            }
            other => other,
        }
    }
}

#[derive(Clone, Copy)]
struct ShortCaptures {
    offsets: [u8; SHORT_OFFSETS],
    len: u8,
}

impl ShortCaptures {
    // The caller has already bounded the subject. Reserve 255 for UNSET.
    fn pack(ov: &[usize]) -> Option<Self> {
        if ov.len() > SHORT_OFFSETS {
            return None;
        }
        let mut offsets = [0; SHORT_OFFSETS];
        for (dst, &src) in offsets.iter_mut().zip(ov) {
            *dst = if src == PCRE2_UNSET {
                u8::MAX
            } else {
                u8::try_from(src).ok()?
            };
        }
        Some(Self {
            offsets,
            len: ov.len() as u8,
        })
    }

    // Bias before widening so the packed sentinel wraps to zero,
    // then unbias at native width to recover PCRE2_UNSET.
    #[inline]
    fn unpack(v: u8) -> usize {
        usize::from(v.wrapping_add(1)).wrapping_sub(1)
    }

    fn expand(self) -> [usize; SHORT_OFFSETS] {
        self.offsets.map(Self::unpack)
    }
}

// The word is exact for up to eight bytes.
const INLINE_SUBJECT: usize = 8;

#[derive(Default)]
struct MatchSet {
    // Reject unrelated candidates before touching their owners or offsets.
    keys: [u64; MATCH_WAYS],
    entries: [Option<ShortMatch>; MATCH_WAYS],
}

struct ShortMatch {
    pattern: std::rc::Weak<Pce>,
    search: u32,
    result: ShortResult,
}

#[inline]
fn subject_ends(subject: &[u8]) -> [u64; 2] {
    [
        u64::from_le_bytes(*subject.first_chunk().unwrap()),
        u64::from_le_bytes(*subject.last_chunk().unwrap()),
    ]
}

// Both PHP strings and borrowed byte slices select a set with bounded
// loads. Avoid hashing the whole subject before verifying a candidate.
#[inline(always)]
fn subject_word(subject: &[u8]) -> u64 {
    match subject {
        [] => 0,
        [a] => u64::from(*a),
        [a, b] => u64::from(u16::from_le_bytes([*a, *b])),
        [a, b, c] => u64::from(u32::from_le_bytes([*a, *b, *c, 0])),
        _ if subject.len() <= INLINE_SUBJECT => {
            let first = u32::from_le_bytes(*subject.first_chunk().unwrap());
            let last = u32::from_le_bytes(*subject.last_chunk().unwrap());
            u64::from(first) | (u64::from(last) << 32)
        }
        _ => {
            let [first, last] = subject_ends(subject);
            let ends = first ^ last.rotate_left(29);
            if subject.len() <= 16 {
                return ends;
            }
            // Cover every byte through length 40. Sampling just the middle
            // and ends leaves gaps where varying fields can all map to a
            // single set. A hit still verifies the full subject.
            let word = |at: usize| u64::from_le_bytes(*subject[at..].first_chunk().unwrap());
            let middle = word((subject.len() - 8) / 2).rotate_left(43);
            if subject.len() <= 24 {
                return ends ^ middle;
            }
            ends ^ middle ^ word(8).rotate_left(13) ^ word(subject.len() - 16).rotate_left(53)
        }
    }
}

#[inline]
fn match_key(subject: &[u8], pce: &Pce, search: u32) -> u64 {
    // For a fixed pattern and search this is a permutation of subject_word:
    // XOR and multiplication by an odd number both preserve all 64 bits.
    // Thus the key still identifies inline subjects exactly.
    let pattern = (std::ptr::from_ref(pce) as usize >> 4) as u64;
    let word = subject_word(subject) ^ pattern ^ u64::from(search).rotate_left(17);
    word.wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

// Equal keys, pattern identities and search modes imply equal subject_word.
// The prefix must cover every load except the final word in subject_word.
// Cancelling those loads leaves an invertible rotation of the final word.
// From 25 bytes on, even the middle and penultimate words end before it.
#[inline]
fn subject_prefix(subject: &[u8]) -> &[u8] {
    let len = match subject.len() {
        0..=8 => 0,
        9..=16 => 8,
        17..=24 => 16,
        n => n - 8,
    };
    &subject[..len]
}

#[inline]
fn same_subject(saved: &[u8], subject: &[u8]) -> bool {
    // The probe has already compared the length and the reversible key.
    // Check fixed-width prefixes directly without constructing a subslice.
    match subject.len() {
        0..=INLINE_SUBJECT => true,
        9..=16 => saved.first_chunk::<8>() == subject.first_chunk::<8>(),
        17..=24 => saved.first_chunk::<16>() == subject.first_chunk::<16>(),
        len => cached_bytes_equal(&saved[..len - 8], &subject[..len - 8]),
    }
}

// Keep the immutable compiled entry borrowed while updating match state.
// Only a caller that outlives the thread-local borrow needs another owner.
struct PatternCache {
    entries: FastIndexMap<Rc<[u8]>, Rc<Pce>>,
    recent: [[Option<RecentPattern>; 2]; 64],
}

// Share the compiled cache's immutable bytes. A PHP string address alone
// can be reused for a different pattern between consecutive calls.
struct RecentPattern {
    key: Rc<[u8]>,
    pce: Rc<Pce>,
}

struct MatchState {
    // Fixed extents let a set index derived from the high key bits address
    // both tables without loading and checking two dynamic lengths.
    short_matches: Box<[MatchSet; MATCH_SETS]>,
    next_way: [u8; MATCH_SETS],
    subjects: Box<[[u8; CACHED_PREFIX]; SHORT_MATCH_SLOTS]>,
    mctx: *mut pcre2_match_context_8,
    // Search keys follow the live INI settings even when a cached result
    // lets us defer configuring the native context.
    seen_rev: u64,
    // Byte-class proofs live outside the sets cleared on epoch wrap.
    // Keep the full INI revision of the last limit change (zero for defaults).
    limits_rev: u64,
    limits: Option<MatchLimits>,
    context_dirty: bool,
    limit_epoch: u8,
    jit_stack: *mut pcre2_jit_stack_8,
}

struct Globals {
    patterns: PatternCache,
    matches: MatchState,
    cctx: *mut pcre2_compile_context_8,
    /// `char_tables`: locale name -> `pcre2_maketables()`. Never freed: a
    /// compiled code keeps the pointer (`re->tables`) for its whole life.
    tables: Vec<(Vec<u8>, *const u8)>,
}

struct ThreadState {
    // setlocale can run before the first PCRE call. Keep the native
    // contexts lazy while sharing a single thread-local lookup.
    // LC_CTYPE is absent for the C locale (string.c:5054).
    ctype: Option<Vec<u8>>,
    globals: Option<Globals>,
}

thread_local! {
    static G: RefCell<ThreadState> = const {
        RefCell::new(ThreadState { ctype: None, globals: None })
    };
}

// Initialize the tables on the heap without a full-sized stack temporary.
fn match_table<T, const N: usize>(init: impl FnMut() -> T) -> Box<[T; N]> {
    let _metadata = crate::mem::pause();
    std::iter::repeat_with(init)
        .take(N)
        .collect::<Box<[_]>>()
        .try_into()
        .unwrap_or_else(|_| unreachable!())
}

fn with_g<R>(f: impl FnOnce(&mut Globals) -> R) -> R {
    G.with(|g| {
        let mut g = g.borrow_mut();
        let g = g.globals.get_or_insert_with(|| unsafe {
            let cctx = pcre2_compile_context_create_8(std::ptr::null_mut());
            let mctx = pcre2_match_context_create_8(std::ptr::null_mut());
            let jit_stack = pcre2_jit_stack_create_8(
                PCRE_JIT_STACK_MIN_SIZE,
                PCRE_JIT_STACK_MAX_SIZE,
                std::ptr::null_mut(),
            );
            configure_context(mctx, jit_stack, DEFAULT_LIMITS);
            Globals {
                patterns: PatternCache {
                    entries: FastIndexMap::default(),
                    recent: [const { [None, None] }; 64],
                },
                matches: MatchState {
                    next_way: [0; MATCH_SETS],
                    short_matches: match_table(MatchSet::default),
                    subjects: match_table(|| [0; CACHED_PREFIX]),
                    mctx,
                    seen_rev: 0,
                    limits_rev: 0,
                    limits: None,
                    context_dirty: false,
                    limit_epoch: 0,
                    jit_stack,
                },
                cctx,
                tables: Vec::new(),
            }
        });
        f(g)
    })
}

pub(super) fn ini_long(vm: &Vm, name: &[u8], def: i64) -> i64 {
    vm.ini.get(name).map_or(def, ini_long_value)
}

fn ini_long_value(v: &ZStr) -> i64 {
    // Short unsigned decimal INI values fit exactly. Leave signs,
    // whitespace, exponents and numeric prefixes to PHP conversion.
    let bytes = v.as_bytes();
    if bytes.len() <= 18 {
        let mut n = 0i64;
        for &byte in bytes {
            if !byte.is_ascii_digit() {
                return to_long(&Zval::Str(v.clone()));
            }
            n = n * 10 + i64::from(byte - b'0');
        }
        return n;
    }
    to_long(&Zval::Str(v.clone()))
}

fn ini_jit(vm: &Vm) -> bool {
    !cfg!(target_os = "wasi") && vm.ini.get(JIT).is_none_or(ini_jit_value)
}

fn ini_jit_value(v: &ZStr) -> bool {
    let b = v.as_bytes();
    if b == b"1" {
        return true;
    }
    !(b.is_empty()
        || b == b"0"
        || b.eq_ignore_ascii_case(b"off")
        || b.eq_ignore_ascii_case(b"false")
        || b.eq_ignore_ascii_case(b"no")
        || b.eq_ignore_ascii_case(b"none"))
        && (to_long(&Zval::Str(v.clone())) != 0
            || b.eq_ignore_ascii_case(b"on")
            || b.eq_ignore_ascii_case(b"true")
            || b.eq_ignore_ascii_case(b"yes"))
}

/// The match context with the current INI limits applied.
fn mctx(vm: &Vm) -> *mut pcre2_match_context_8 {
    with_g(|g| {
        g.matches.select_limits(vm);
        g.matches.context()
    })
}

const DEFAULT_LIMITS: MatchLimits = (1_000_000, 100_000, !cfg!(target_os = "wasi"));

const BACKTRACK_LIMIT: &[u8] = b"pcre.backtrack_limit";
const RECURSION_LIMIT: &[u8] = b"pcre.recursion_limit";
const JIT: &[u8] = b"pcre.jit";

impl MatchState {
    #[inline]
    fn select_limits(&mut self, vm: &Vm) {
        let rev = vm.ini.revision();
        if self.seen_rev != rev {
            self.sync_limits(vm, rev);
        }
    }

    #[inline(never)]
    fn sync_limits(&mut self, vm: &Vm, rev: u64) {
        let limits = (
            ini_long(vm, BACKTRACK_LIMIT, DEFAULT_LIMITS.0.into()) as u32,
            ini_long(vm, RECURSION_LIMIT, DEFAULT_LIMITS.1.into()) as u32,
            ini_jit(vm),
        );
        let limits = (limits != DEFAULT_LIMITS).then_some(limits);
        // Unrelated INI writes leave both cached searches and any pending
        // native context update intact.
        self.seen_rev = rev;
        if self.limits == limits {
            return;
        }
        // Even a miss can become a limit error. Retire old keys before
        // their epoch can recur, independently of native context updates.
        self.limit_epoch = self.limit_epoch.wrapping_add(1);
        if self.limit_epoch == 0 {
            self.short_matches.fill_with(Default::default);
        }
        self.limits_rev = if limits.is_none() { 0 } else { rev };
        self.limits = limits;
        self.context_dirty = true;
    }

    fn context(&mut self) -> *mut pcre2_match_context_8 {
        if self.context_dirty {
            configure_context(
                self.mctx,
                self.jit_stack,
                self.limits.unwrap_or(DEFAULT_LIMITS),
            );
            self.context_dirty = false;
        }
        self.mctx
    }
}

fn configure_context(
    mctx: *mut pcre2_match_context_8,
    stack: *mut pcre2_jit_stack_8,
    (bt, rl, jit): MatchLimits,
) {
    unsafe {
        pcre2_set_match_limit_8(mctx, bt);
        pcre2_set_depth_limit_8(mctx, rl);
        let stack = if jit {
            stack.cast()
        } else {
            std::ptr::null_mut()
        };
        pcre2_jit_stack_assign_8(mctx, None, stack);
    }
}

fn fwarn(vm: &mut Vm, msg: &[u8]) {
    let mut m = vm.current_function_name().into_bytes();
    m.extend_from_slice(b"(): ");
    m.extend_from_slice(msg);
    let (file, line) = vm.current_location();
    vm.error_at_bytes(crate::vm::errors::E::WARNING, &m, file, line);
}

/// `pcre_handle_exec_error`.
fn handle_exec_error(vm: &mut Vm, code: i32) {
    let c = match code {
        PCRE2_ERROR_MATCHLIMIT => PHP_PCRE_BACKTRACK_LIMIT_ERROR,
        PCRE2_ERROR_RECURSIONLIMIT => PHP_PCRE_RECURSION_LIMIT_ERROR,
        PCRE2_ERROR_BADUTFOFFSET => PHP_PCRE_BAD_UTF8_OFFSET_ERROR,
        PCRE2_ERROR_JIT_STACKLIMIT => PHP_PCRE_JIT_STACKLIMIT_ERROR,
        c if (PCRE2_ERROR_UTF8_ERR21..=PCRE2_ERROR_UTF8_ERR1).contains(&c) => {
            PHP_PCRE_BAD_UTF8_ERROR
        }
        _ => PHP_PCRE_INTERNAL_ERROR,
    };
    vm.ext.preg_last_error = c;
}

fn error_message(code: i32) -> Vec<u8> {
    let mut buf = [0u8; 128];
    unsafe {
        pcre2_get_error_message_8(code, buf.as_mut_ptr(), buf.len());
    }
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    buf[..n].to_vec()
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

/// `try_setlocale`'s bookkeeping for LC_CTYPE/LC_ALL (string.c:5044).
pub(crate) fn set_ctype_string(retval: &[u8]) {
    G.with(|g| {
        g.borrow_mut().ctype = if retval == b"C" {
            None
        } else {
            Some(retval.to_vec())
        }
    });
}

/// `char_tables`: `pcre2_maketables()` under the current locale, built once.
fn char_tables(locale: &[u8]) -> *const u8 {
    with_g(|g| {
        if let Some((_, t)) = g.tables.iter().find(|(k, _)| k.as_slice() == locale) {
            return *t;
        }
        let t = unsafe { pcre2_maketables_8(std::ptr::null_mut()) };
        g.tables.push((locale.to_vec(), t));
        t
    })
}

/// `pcre_get_compiled_regex_cache`.
pub fn get_compiled(vm: &mut Vm, regex: &[u8]) -> Option<Rc<Pce>> {
    // a locale-aware pattern is cached under `LC_CTYPE . regex`, so switching
    // locale recompiles it against that locale's character tables
    let (ctype, cached) = G.with(|state| {
        let mut state = state.borrow_mut();
        match &state.ctype {
            Some(locale) => (Some(locale.clone()), None),
            None => (
                None,
                state
                    .globals
                    .as_mut()
                    .and_then(|g| g.patterns.lookup(regex).cloned()),
            ),
        }
    });
    if cached.is_some() {
        return cached;
    }
    let key: Rc<[u8]> = match &ctype {
        Some(c) => {
            let mut k = c.clone();
            k.extend_from_slice(regex);
            k.into()
        }
        None => Rc::from(regex),
    };
    if ctype.is_some()
        && let Some(p) = with_g(|g| g.patterns.entries.get(&key).cloned())
    {
        return Some(p);
    }
    let end = regex.len();
    let mut p = 0;
    while p < end && is_space(regex[p]) {
        p += 1;
    }
    if p >= end {
        fwarn(vm, b"Empty regular expression");
        handle_exec_error(vm, PCRE2_ERROR_INTERNAL);
        return None;
    }
    let delimiter = regex[p];
    p += 1;
    if delimiter.is_ascii_alphanumeric() || delimiter == b'\\' || delimiter == 0 {
        fwarn(
            vm,
            b"Delimiter must not be alphanumeric, backslash, or NUL byte",
        );
        handle_exec_error(vm, PCRE2_ERROR_INTERNAL);
        return None;
    }
    let start_delimiter = delimiter;
    let end_delimiter = match delimiter {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        b'<' => b'>',
        d => d,
    };
    let mut pp = p;
    if start_delimiter == end_delimiter {
        while pp < end {
            if regex[pp] == b'\\' && pp + 1 < end {
                pp += 1;
            } else if regex[pp] == end_delimiter {
                break;
            }
            pp += 1;
        }
    } else {
        let mut brackets = 1;
        while pp < end {
            if regex[pp] == b'\\' && pp + 1 < end {
                pp += 1;
            } else if regex[pp] == end_delimiter {
                brackets -= 1;
                if brackets <= 0 {
                    break;
                }
            } else if regex[pp] == start_delimiter {
                brackets += 1;
            }
            pp += 1;
        }
    }
    if pp >= end {
        let mut m = if start_delimiter == end_delimiter {
            b"No ending delimiter '".to_vec()
        } else {
            b"No ending matching delimiter '".to_vec()
        };
        m.push(end_delimiter);
        m.extend_from_slice(b"' found");
        fwarn(vm, &m);
        handle_exec_error(vm, PCRE2_ERROR_INTERNAL);
        return None;
    }
    let pattern = &regex[p..pp];
    pp += 1;
    let mut coptions: u32 = 0;
    let mut eoptions: u32 = 0;
    while pp < end {
        let c = regex[pp];
        pp += 1;
        match c {
            b'i' => coptions |= PCRE2_CASELESS,
            b'm' => coptions |= PCRE2_MULTILINE,
            b'n' => coptions |= PCRE2_NO_AUTO_CAPTURE,
            b's' => coptions |= PCRE2_DOTALL,
            b'x' => coptions |= PCRE2_EXTENDED,
            b'A' => coptions |= PCRE2_ANCHORED,
            b'D' => coptions |= PCRE2_DOLLAR_ENDONLY,
            b'r' => eoptions |= PCRE2_EXTRA_CASELESS_RESTRICT,
            b'S' | b'X' => {}
            b'U' => coptions |= PCRE2_UNGREEDY,
            b'u' => coptions |= PCRE2_UTF | PCRE2_UCP | PCRE2_NEVER_BACKSLASH_C,
            b'J' => coptions |= PCRE2_DUPNAMES,
            b' ' | b'\n' | b'\r' => {}
            _ => {
                if c != 0 {
                    let mut m = b"Unknown modifier '".to_vec();
                    m.push(c);
                    m.push(b'\'');
                    fwarn(vm, &m);
                } else {
                    fwarn(vm, b"NUL byte is not a valid modifier");
                }
                handle_exec_error(vm, PCRE2_ERROR_INTERNAL);
                return None;
            }
        }
    }
    let jit_on = ini_jit(vm);
    let cctx = with_g(|g| g.cctx);
    // the C locale keeps PCRE2's built-in tables (php_pcre.c:755)
    let tables = match &ctype {
        Some(c) => char_tables(c),
        None => std::ptr::null(),
    };
    let mut errnumber: libc::c_int = 0;
    let mut erroffset: usize = 0;
    let re = unsafe {
        pcre2_set_character_tables_8(cctx, tables);
        pcre2_set_compile_extra_options_8(cctx, eoptions);
        pcre2_compile_8(
            pattern.as_ptr(),
            pattern.len(),
            coptions,
            &mut errnumber,
            &mut erroffset,
            cctx,
        )
    };
    if re.is_null() {
        let msg = if errnumber as u32 == PCRE2_ERROR_BACKSLASH_C_CALLER_DISABLED {
            b"using \\C is incompatible with the 'u' modifier".to_vec()
        } else {
            error_message(errnumber)
        };
        let mut m = b"Compilation failed: ".to_vec();
        m.extend_from_slice(&msg);
        m.extend_from_slice(format!(" at offset {erroffset}").as_bytes());
        fwarn(vm, &m);
        handle_exec_error(vm, PCRE2_ERROR_INTERNAL);
        return None;
    }
    // In-pattern (*UTF) / (*UTF8) enables UTF mode without the /u modifier,
    // so PCRE2_NEVER_BACKSLASH_C was not set at compile time. Reject \C in
    // UTF mode here to match php_pcre.c.
    let mut all_options: u32 = 0;
    let mut has_backslash_c: u32 = 0;
    unsafe {
        pcre2_pattern_info_8(
            re,
            PCRE2_INFO_ALLOPTIONS,
            &mut all_options as *mut _ as *mut libc::c_void,
        );
        pcre2_pattern_info_8(
            re,
            PCRE2_INFO_HASBACKSLASHC,
            &mut has_backslash_c as *mut _ as *mut libc::c_void,
        );
    }
    if all_options & PCRE2_UTF != 0 && has_backslash_c != 0 {
        unsafe { pcre2_code_free_8(re) };
        fwarn(
            vm,
            b"Compilation failed: using \\C is incompatible with UTF-8 mode",
        );
        handle_exec_error(vm, PCRE2_ERROR_INTERNAL);
        return None;
    }
    let mut jit = false;
    if jit_on {
        let rc = unsafe { pcre2_jit_compile_8(re, PCRE2_JIT_COMPLETE) };
        if rc >= 0 {
            let mut sz: usize = 0;
            if unsafe {
                pcre2_pattern_info_8(
                    re,
                    PCRE2_INFO_JITSIZE,
                    &mut sz as *mut _ as *mut libc::c_void,
                )
            } == 0
                && sz > 0
            {
                jit = true;
            }
        } else if rc == PCRE2_ERROR_NOMEMORY {
            fwarn(vm, b"Allocation of JIT memory failed, PCRE JIT will be disabled. This is likely caused by security restrictions. Either grant PHP permission to allocate executable memory, or set pcre.jit=0");
        } else {
            let mut m = b"JIT compilation failed: ".to_vec();
            m.extend_from_slice(&error_message(rc));
            fwarn(vm, &m);
            handle_exec_error(vm, PCRE2_ERROR_INTERNAL);
        }
    }
    let mut capture_count: u32 = 0;
    let mut name_count: u32 = 0;
    unsafe {
        pcre2_pattern_info_8(
            re,
            PCRE2_INFO_CAPTURECOUNT,
            &mut capture_count as *mut _ as *mut libc::c_void,
        );
        pcre2_pattern_info_8(
            re,
            PCRE2_INFO_NAMECOUNT,
            &mut name_count as *mut _ as *mut libc::c_void,
        );
    }
    let pce = Rc::new_cyclic(|identity| Pce {
        identity: identity.clone(),
        re,
        jit,
        compile_options: coptions,
        capture_count,
        name_count,
        byte_class: ByteClass::recognize(pattern, coptions),
        byte_predicates: OnceCell::new(),
        subpats_table: OnceCell::new(),
        cached_md: Cell::default(),
    });
    with_g(|g| {
        if g.patterns.entries.len() >= PCRE_CACHE_SIZE {
            // pcre_clean_cache: drop the oldest entries not in use
            g.patterns.recent.fill_with(Default::default);
            g.matches.short_matches.fill_with(Default::default);
            let mut num_clean = PCRE_CACHE_SIZE / 8;
            g.patterns.entries.retain(|_, v| {
                if num_clean > 0 && Rc::strong_count(v) == 1 {
                    num_clean -= 1;
                    false
                } else {
                    true
                }
            });
        }
        if g.patterns.entries.insert(key, pce.clone()).is_some() {
            // A diagnostic handler may have compiled the same key reentrantly.
            g.patterns.recent.fill_with(Default::default);
        }
    });
    Some(pce)
}

/// `_php_mb_match_regex`: compile `pattern` caseless (no delimiters) and
/// test `subject` for a match. None when the pattern does not compile.
pub fn match_caseless(vm: &mut Vm, pattern: &[u8], subject: &[u8]) -> Option<bool> {
    let cctx = with_g(|g| g.cctx);
    let mut errnumber: libc::c_int = 0;
    let mut erroffset: usize = 0;
    let re = unsafe {
        // mbstring reuses php_pcre_cctx() as-is, keeping whatever character
        // tables the last preg_* compile left there (mbstring.c:508)
        pcre2_set_compile_extra_options_8(cctx, 0);
        pcre2_compile_8(
            pattern.as_ptr(),
            pattern.len(),
            PCRE2_CASELESS,
            &mut errnumber,
            &mut erroffset,
            cctx,
        )
    };
    if re.is_null() {
        let mut m = b"Compilation failed: ".to_vec();
        m.extend_from_slice(&error_message(errnumber));
        m.extend_from_slice(format!(" at offset {erroffset}").as_bytes());
        fwarn(vm, &m);
        return None;
    }
    let md = unsafe { pcre2_match_data_create_from_pattern_8(re, std::ptr::null_mut()) };
    let ptr = if subject.is_empty() {
        c"".as_ptr().cast()
    } else {
        subject.as_ptr()
    };
    let rc = unsafe { pcre2_match_8(re, ptr, subject.len(), 0, 0, md, mctx(vm)) };
    unsafe {
        pcre2_match_data_free_8(md);
        pcre2_code_free_8(re);
    }
    Some(rc >= 0)
}

/// Per-call match data (`pcre2_match_data_create_from_pattern`).
struct MatchData<'a> {
    pce: &'a Pce,
    md: *mut pcre2_match_data_8,
    n: usize,
}

impl<'a> MatchData<'a> {
    fn new(pce: &'a Pce) -> MatchData<'a> {
        // The offset capacity belongs to the match data allocation. Take
        // both out of the cache until any nested matches have finished.
        let (mut md, mut n) = pce.cached_md.take();
        if md.is_null() {
            md = unsafe { pcre2_match_data_create_from_pattern_8(pce.re, std::ptr::null_mut()) };
            n = unsafe { pcre2_get_ovector_count_8(md) } as usize;
        }
        MatchData { pce, md, n }
    }
    fn ov(&self, count: i32) -> &[usize] {
        // The match data owns the offsets. Matcher requires a mutable
        // borrow to run another match, so the slice cannot span an update.
        let pairs = (count.max(1) as usize).min(self.n);
        unsafe { std::slice::from_raw_parts(pcre2_get_ovector_pointer_8(self.md), pairs * 2) }
    }
    /// Match data can still contain a MARK from a previous use when
    /// the first search came from the unmarked capture cache.
    fn captures<'m>(
        &'m self,
        count: i32,
        saved: Option<&'m [usize; SHORT_OFFSETS]>,
        need_mark: bool,
    ) -> (&'m [usize], Option<&'m [u8]>) {
        match saved {
            Some(ov) => (&ov[..count as usize * 2], None),
            None => (self.ov(count), if need_mark { self.mark() } else { None }),
        }
    }

    /// Cache only complete native offset pairs. Never publish an error,
    /// a truncated vector or a match whose MARK would be lost.
    fn short_result(&self, count: i32) -> Option<ShortResult> {
        if count == PCRE2_ERROR_NOMATCH {
            Some(ShortResult::Miss)
        } else if count > 0 && count as usize <= SHORT_OFFSETS / 2 && !self.has_mark() {
            ShortCaptures::pack(self.ov(count)).map(ShortResult::Captures)
        } else {
            None
        }
    }

    fn has_mark(&self) -> bool {
        !unsafe { pcre2_get_mark_8(self.md) }.is_null()
    }
    fn mark(&self) -> Option<&[u8]> {
        let p = unsafe { pcre2_get_mark_8(self.md) };
        if p.is_null() {
            return None;
        }
        // The mark and its preceding length byte belong to the compiled
        // pattern retained by this match data. Copy once into the PHP string.
        unsafe {
            let len = *p.sub(1) as usize;
            Some(std::slice::from_raw_parts(p, len))
        }
    }
}

impl Drop for MatchData<'_> {
    fn drop(&mut self) {
        if self.pce.cached_md.get().0.is_null() {
            self.pce.cached_md.set((self.md, self.n));
        } else {
            unsafe { pcre2_match_data_free_8(self.md) }
        }
    }
}

struct Matcher<'a> {
    pce: &'a Pce,
    md: MatchData<'a>,
    mctx: *mut pcre2_match_context_8,
    subject: &'a [u8],
}

/// Store the result with exactly the search mode used by the probe. A
/// validating PCRE search and a direct JIT search can have different limits.
#[derive(Clone, Copy)]
struct MatchSlot {
    key: u64,
    set: u16,
    way: u8,
    search: u32,
}

impl MatchState {
    /// Probe the compact keys first. A collision can conceal a later hit,
    /// so keep looking after a failed identity or full subject comparison.
    /// Inline to fold the zero offset used by predicate and replacement callers.
    #[inline(always)]
    fn probe_match(
        &self,
        pce: &Pce,
        subject: &[u8],
        options: u32,
        start: usize,
    ) -> (Option<MatchSlot>, Option<&ShortResult>) {
        if subject.len() > CACHED_SUBJECT || start > subject.len() {
            return (None, None);
        }
        debug_assert!(matches!(options, 0 | PCRE2_NO_UTF_CHECK));
        // The bounds above leave a byte for each offset. Check validation
        // mode and the live limit epoch in the same comparison.
        let search = u32::from_ne_bytes([
            subject.len() as u8,
            start as u8,
            u8::from(options == 0),
            self.limit_epoch,
        ]);
        let key = match_key(subject, pce, search);
        let set = (key >> (u64::BITS - MATCH_SETS.ilog2())) as usize;
        let bucket = &self.short_matches[set];
        let slot = |way| MatchSlot {
            key,
            set: set as u16,
            way,
            search,
        };
        for (i, &candidate) in bucket.keys.iter().enumerate() {
            if candidate == key
                && let Some(entry) = &bucket.entries[i]
                && entry.search == search
                // The weak owner pins the allocation even after eviction.
                // Compare its data address with the already borrowed pattern.
                && std::ptr::eq(entry.pattern.as_ptr(), pce)
                && (subject.len() <= INLINE_SUBJECT
                    || same_subject(&self.subjects[MATCH_WAYS * set + i], subject))
            {
                return (Some(slot(i as u8)), Some(&entry.result));
            }
        }
        (Some(slot(self.next_way[set])), None)
    }

    fn store_match(&mut self, slot: MatchSlot, pce: &Pce, subject: &[u8], result: ShortResult) {
        let set = usize::from(slot.set);
        let way = usize::from(slot.way);
        let bucket = &mut self.short_matches[set];
        // Updating a capture or run in place must not skip a vacant way.
        if slot.way == self.next_way[set] {
            self.next_way[set] = ((way + 1) % MATCH_WAYS) as u8;
        }
        bucket.keys[way] = slot.key;
        if subject.len() > INLINE_SUBJECT {
            let prefix = subject_prefix(subject);
            self.subjects[MATCH_WAYS * set + way][..prefix.len()].copy_from_slice(prefix);
        }
        let target = &mut bucket.entries[way];
        if let Some(entry) = target
            && std::ptr::eq(entry.pattern.as_ptr(), pce)
        {
            entry.search = slot.search;
            entry.result = result;
        } else {
            *target = Some(ShortMatch {
                pattern: pce.identity.clone(),
                search: slot.search,
                result,
            });
        }
    }
}

impl PatternCache {
    /// Probe the two recent owners directly, without chasing an index
    /// through the full table. Interior bytes distinguish common prefixes
    /// and suffixes. Only exact binary equality establishes a hit.
    #[inline(always)]
    fn lookup(&mut self, regex: &[u8]) -> Option<&Rc<Pce>> {
        let len = regex.len();
        if len == 0 {
            return None;
        }
        // Retain five low bits from the second byte in the 64-set index.
        let slot = len ^ usize::from(regex[len / 2]) ^ (usize::from(regex[len / 3]) << 1);
        let recent = &mut self.recent[slot % self.recent.len()];
        if !recent[0]
            .as_ref()
            .is_some_and(|entry| cached_bytes_equal(&entry.key, regex))
        {
            Self::promote(&self.entries, regex, recent)?;
        }
        recent[0].as_ref().map(|entry| &entry.pce)
    }

    #[inline(never)]
    fn promote(
        entries: &FastIndexMap<Rc<[u8]>, Rc<Pce>>,
        regex: &[u8],
        recent: &mut [Option<RecentPattern>; 2],
    ) -> Option<()> {
        if !recent[1]
            .as_ref()
            .is_some_and(|entry| cached_bytes_equal(&entry.key, regex))
        {
            let (_, key, pce) = entries.get_full(regex)?;
            recent[1] = Some(RecentPattern {
                key: key.clone(),
                pce: pce.clone(),
            });
        }
        recent.swap(0, 1);
        Some(())
    }
}

/// Check the locale, look up the pattern and apply live limits in one
/// thread-local access. Only non-reentrant work may run under this borrow.
#[inline]
fn with_cached_pattern<R>(
    vm: &Vm,
    regex: &ZStr,
    use_pattern: impl FnOnce(&mut MatchState, &Rc<Pce>) -> Option<R>,
) -> Option<R> {
    if vm.ext.preg_last_error != PHP_PCRE_NO_ERROR {
        return None;
    }
    G.with(|state| {
        let mut state = state.borrow_mut();
        if state.ctype.is_some() {
            return None;
        }
        let g = state.globals.as_mut()?;
        let pce = g.patterns.lookup(regex)?;
        g.matches.select_limits(vm);
        use_pattern(&mut g.matches, pce)
    })
}

// Short callback transforms can keep the cache's byte offsets through
// result construction. Literal replacements also support large subjects.
#[derive(Default)]
struct ReplacementSpans<T> {
    pairs: [[T; 2]; 8],
    len: usize,
}

impl<T: Copy + Default + From<u8> + TryFrom<usize> + Into<usize>> ReplacementSpans<T> {
    fn pairs(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.pairs[..self.len]
            .iter()
            .map(|&[a, b]| (a.into(), b.into()))
    }

    // Only whole matches are needed for literal replacements and callbacks
    // whose sole input is the string at capture zero. Do not retain PHP
    // values or callback results. Every caller still validates its target.
    fn collect(
        vm: &Vm,
        regex: &ZStr,
        subject: &ZStr,
        callback: bool,
        limit: usize,
    ) -> Option<Self> {
        with_cached_pattern(vm, regex, |g, pce| {
            if callback && pce.name_count != 0 && pce.subpats_table.get().is_none() {
                return None;
            }
            let options = if pce.utf() { 0 } else { PCRE2_NO_UTF_CHECK };
            let (index, cached) = g.probe_match(pce, subject, options, 0);
            let first = match cached {
                Some(ShortResult::Miss) => return Some(Self::default()),
                Some(ShortResult::Spans { offsets, len }) => {
                    if callback && pce.capture_count != 0 {
                        return None;
                    }
                    let mut run = Self {
                        len: usize::from(*len).min(limit),
                        ..Self::default()
                    };
                    for (pair, span) in run.pairs.iter_mut().zip(&offsets[..run.len]) {
                        *pair = span.map(T::from);
                    }
                    return Some(run);
                }
                Some(ShortResult::Captures(hit)) => {
                    let [a, b, ..] = hit.offsets;
                    Some([usize::from(a), usize::from(b)])
                }
                _ => None,
            };
            Self::search(g, pce, subject, callback, limit, index, first)
        })
    }

    // Keep native match data and the retry loop off the hit path.
    #[inline(never)]
    fn search(
        g: &mut MatchState,
        pce: &Pce,
        subject: &[u8],
        callback: bool,
        limit: usize,
        index: Option<MatchSlot>,
        mut first: Option<[usize; 2]>,
    ) -> Option<Self> {
        let mut run = Self::default();
        let options = if pce.utf() { 0 } else { PCRE2_NO_UTF_CHECK };
        let mut matcher = Matcher::with_context(pce, subject, g.context());
        let mut end = 0;
        let mut marked = false;
        loop {
            // A saved first search excludes MARK. Only consult native
            // match data after a live search has overwritten it.
            let [a, b] = if let Some(pair) = first.take() {
                pair
            } else {
                let rc = if run.len == 0 {
                    matcher.first(0, options)
                } else {
                    matcher.next(end)
                };
                if rc == PCRE2_ERROR_NOMATCH {
                    break;
                }
                if rc <= 0 {
                    return None;
                }
                marked |= matcher.md.has_mark();
                let ov = matcher.md.ov(rc);
                [ov[0], ov[1]]
            };
            // A limited replacement stops after the same lookahead as
            // replace_impl. A prefix cannot stand in for a complete run.
            if run.len == limit {
                return Some(run);
            }
            // Empty matches require an anchored retry. Leave those and
            // unusual spans (including reversed offsets) to replace_impl.
            if a < end || b <= a || b > subject.len() {
                return None;
            }
            if callback && (marked || pce.capture_count != 0) {
                return None;
            }
            *run.pairs.get_mut(run.len)? = [T::try_from(a).ok()?, T::try_from(b).ok()?];
            run.len += 1;
            end = b;
        }
        if let Some(i) = index
            && !marked
            && run.len <= SHORT_OFFSETS / 2
        {
            let result = if run.len == 0 {
                ShortResult::Miss
            } else {
                let mut offsets = [[0; 2]; SHORT_OFFSETS / 2];
                for (dst, (start, end)) in offsets.iter_mut().zip(run.pairs()) {
                    *dst = [start as u8, end as u8];
                }
                ShortResult::Spans {
                    offsets,
                    len: run.len as u8,
                }
            };
            g.store_match(i, pce, subject, result);
        }
        Some(run)
    }
}

pub(crate) fn cached_literal_replace(
    vm: &Vm,
    regex: &ZStr,
    replacement: &ZStr,
    subject: &ZStr,
) -> Option<(ZStr, usize)> {
    let special = match replacement.as_bytes() {
        [] => false,
        [byte] => matches!(*byte, b'\\' | b'$'),
        bytes => memchr::memchr2(b'\\', b'$', bytes).is_some(),
    };
    if special {
        return replacement_misses(vm, regex, subject).then(|| (subject.clone(), 0));
    }
    let run = ReplacementSpans::<usize>::collect(vm, regex, subject, false, usize::MAX)?;
    if run.len == 0 {
        return Some((subject.clone(), 0));
    }
    if run.len == 1 {
        let [start, end] = run.pairs[0];
        let len = (subject.len() - (end - start)).checked_add(replacement.len())?;
        if !crate::mem::has_string_result_headroom(len) {
            return None;
        }
        return Some((
            super::string::join_pair(&subject[..start], replacement, &subject[end..], len),
            1,
        ));
    }
    // Spans are disjoint, so the removed bytes cannot exceed the
    // subject length. Check the total expansion only once.
    let mut removed = 0;
    let mut same_width = subject.len() <= CACHED_SUBJECT;
    for (start, end) in run.pairs() {
        removed += end - start;
        same_width &= end - start == replacement.len();
    }
    let len = (subject.len() - removed).checked_add(replacement.len().checked_mul(run.len)?)?;
    if !crate::mem::has_string_result_headroom(len) {
        return None;
    }
    if same_width {
        let mut out = ZStr::from_slice(subject);
        let bytes = out.unique_bytes_mut();
        for (start, end) in run.pairs() {
            super::string::copy_short_span(&mut bytes[start..end], replacement);
        }
        return Some((out, run.len));
    }
    let mut out = ZStr::with_capacity(len);
    let mut copied = 0;
    for (start, end) in run.pairs() {
        out.extend_from_slice(&subject[copied..start]);
        out.extend_from_slice(replacement);
        copied = end;
    }
    out.extend_from_slice(&subject[copied..]);
    Some((out, run.len))
}

/// A proven unary transform cannot reenter PHP or change the match limits
/// between matches. Other callbacks must still run in their builtin frame.
pub(crate) fn cached_callback_replace(
    vm: &Vm,
    regex: &ZStr,
    subject: &ZStr,
    builtin: crate::func::FastBuiltin,
    limit: i64,
) -> Option<(Zval, usize)> {
    let run = ReplacementSpans::<u8>::collect(vm, regex, subject, true, limit_of(limit))?;
    if run.len == 0 {
        return Some((Zval::Str(subject.clone()), 0));
    }
    // Spans are disjoint. Even if every byte needs escaping, the result
    // fits in this scratch buffer. Allocate only the final PHP string.
    if subject.len() > SHORT_SUBJECT || !crate::mem::has_string_result_headroom(3 * SHORT_SUBJECT) {
        return None;
    }
    // ASCII case conversion preserves offsets. Apply it directly to
    // the fresh result instead of emitting individual bytes into scratch.
    use crate::func::FastBuiltin;
    if matches!(builtin, FastBuiltin::Strtolower | FastBuiltin::Strtoupper) {
        let mut out = ZStr::from_slice(subject);
        let bytes = out.unique_bytes_mut();
        for (start, end) in run.pairs() {
            if builtin == FastBuiltin::Strtolower {
                bytes[start..end].make_ascii_lowercase();
            } else {
                bytes[start..end].make_ascii_uppercase();
            }
        }
        return Some((Zval::Str(out), run.len));
    }
    let mut out = [0; 3 * SHORT_SUBJECT];
    let mut len = 0;
    let mut copied = 0;
    for (start, end) in run.pairs() {
        let next = len + (start - copied);
        super::string::copy_short_span(&mut out[len..next], &subject[copied..start]);
        len = next;
        super::string::transform_bytes(builtin, &subject[start..end], |span| {
            let next = len + span.len();
            super::string::copy_short_span(&mut out[len..next], span);
            len = next;
        })?;
        copied = end;
    }
    let tail = &subject[copied..];
    let string = ZStr::concat_bytes(&out[..len], tail, len == 0 && tail.is_empty());
    Some((Zval::Str(string), run.len))
}

/// A cached replacement can return the original string on a clean miss.
/// Use the same UTF validation and match limits as replace_impl. Leave
/// cache fills, named capture setup and error reporting to the full call.
pub(crate) fn replacement_misses(vm: &Vm, regex: &ZStr, subject: &ZStr) -> bool {
    cached_miss(vm, regex, subject).is_some()
}

// A set-order miss produces a single empty array. Pattern order still
// publishes an entry for every capture, even when nothing matched.
pub(crate) fn empty_match_set(vm: &Vm, regex: &ZStr, subject: &ZStr, flags: i64) -> bool {
    if flags & !(PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL) != PREG_SET_ORDER {
        return false;
    }
    let Some(utf) = cached_miss(vm, regex, subject) else {
        return false;
    };
    if utf {
        remember_valid_utf8(subject);
    }
    true
}

/// A caller that publishes offsets needs the UTF mode of a confirmed miss.
fn cached_miss(vm: &Vm, regex: &ZStr, subject: &ZStr) -> Option<bool> {
    with_cached_pattern(vm, regex, |g, pce| {
        if pce.name_count != 0 && pce.subpats_table.get().is_none() {
            return None;
        }
        let options = if pce.utf() { 0 } else { PCRE2_NO_UTF_CHECK };
        let matched = g.test_pattern::<true>(pce, subject, options, None)?;
        (!matched).then_some(pce.utf())
    })
}

impl MatchState {
    /// Keep the set probe and capture handling out of the byte predicate
    /// path. Errors retry in the framed handler to publish the PCRE error.
    #[inline(never)]
    fn test_pattern<const KEEP_CAPTURES: bool>(
        &mut self,
        pce: &Pce,
        subject: &[u8],
        options: u32,
        class: Option<&ByteClass>,
    ) -> Option<bool> {
        let (index, cached) = self.probe_match(pce, subject, options, 0);
        if let Some(result) = cached {
            return match result {
                ShortResult::Miss => Some(false),
                // A capture search stops before the empty-match retry.
                // Let the framed predicate reuse its offsets and retry.
                ShortResult::Captures(hit)
                    if !KEEP_CAPTURES && hit.offsets[0] == hit.offsets[1] =>
                {
                    None
                }
                _ => Some(true),
            };
        }
        self.search_pattern::<KEEP_CAPTURES>(pce, subject, options, class, index)
    }

    // A cache hit needs no native match data, retry state or offset packing.
    #[inline(never)]
    fn search_pattern<const KEEP_CAPTURES: bool>(
        &mut self,
        pce: &Pce,
        subject: &[u8],
        options: u32,
        class: Option<&ByteClass>,
        index: Option<MatchSlot>,
    ) -> Option<bool> {
        let mut matcher = Matcher::with_context(pce, subject, self.context());
        let rc = matcher.first(0, options);
        if rc <= 0 && rc != PCRE2_ERROR_NOMATCH {
            return None;
        }
        let mut predicate = ShortResult::Matched;
        if !KEEP_CAPTURES && rc > 0 {
            // php_pcre.c:1438 retries even a single match without a
            // captures argument. This search can hit a live PCRE limit.
            let ov = matcher.md.ov(rc);
            if ov[0] == ov[1] {
                let retry = matcher.retry_nonempty(ov[1]);
                if retry < 0 && retry != PCRE2_ERROR_NOMATCH {
                    return None;
                }
            } else if index.is_some()
                && class.is_none()
                && ov[0] < ov[1]
                && let Some(hit) = ShortCaptures::pack(ov)
                && !matcher.md.has_mark()
            {
                // A later capture or replacement can reuse this first
                // search. An anchored retry overwrites the original offsets
                // and must only publish the predicate outcome.
                predicate = ShortResult::Captures(hit);
            }
            if let Some(class) = class {
                class.remember(subject, self.limits_rev);
                return Some(true);
            }
        }
        if let Some(i) = index {
            // A positive miss probe falls through to a framed call. Keep
            // its offsets so the handler need not run the same search again.
            let result = if KEEP_CAPTURES {
                matcher.md.short_result(rc)
            } else if rc == PCRE2_ERROR_NOMATCH {
                Some(ShortResult::Miss)
            } else {
                Some(predicate)
            };
            if let Some(result) = result {
                self.store_match(i, pce, subject, result);
            }
        }
        Some(rc >= 0)
    }
}

/// Fast 2-argument `preg_match(string $pattern, string $subject)` for already-cached
/// patterns with zero Frame/Arguments/ZArray allocation.
pub(crate) fn fast_preg_match_2(vm: &Vm, regex: &ZStr, subject: &[u8]) -> Option<Zval> {
    with_cached_pattern(vm, regex, |g, pce| {
        // A single byte determines both the subject and UTF validation mode.
        // Keep default-limit predicates out of the shared capture cache. Only
        // publish a result after any anchored nonempty retry has succeeded.
        let matched = if let [byte] = subject
            && g.limits_rev == 0
        {
            let table = pce.byte_predicates.get_or_init(|| {
                let _metadata = crate::mem::pause();
                Box::new([const { Cell::new(None) }; 256])
            });
            let entry = &table[usize::from(*byte)];
            if let Some(hit) = entry.get() {
                hit
            } else {
                let hit = g.search_pattern::<false>(
                    pce,
                    subject,
                    pce.match_options(subject),
                    None,
                    None,
                )?;
                entry.set(Some(hit));
                hit
            }
        } else {
            // Each bit proves one exact length under the active limits.
            // Longer subjects still use the ordinary exact-search cache.
            let class = if subject.len() < u64::BITS as usize {
                pce.byte_class.as_deref()
            } else {
                None
            };
            let options = if let Some(c) = class {
                if c.accepts(subject, g.limits_rev) {
                    return Some(Zval::Long(1));
                }
                // ByteClass::recognize excludes UTF patterns.
                PCRE2_NO_UTF_CHECK
            } else {
                pce.match_options(subject)
            };
            g.test_pattern::<false>(pce, subject, options, class)?
        };
        Some(Zval::Long(matched.into()))
    })
}

/// Frameless fast path for 3/4/5-arg `preg_match($regex, $subject, $matches [, $flags [, $offset]])`.
/// Avoids creating a `ZRef`, `Call`, `Frame`, and `Arguments` on the dominant hot path.
pub(crate) fn fast_preg_match_matches(
    vm: &Vm,
    regex: &ZStr,
    subject: &[u8],
    flags: i64,
    start_offset: i64,
) -> Option<(Zval, ZArray)> {
    const ALLOWED_FLAGS: i64 = PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL;
    let start = usize::try_from(start_offset).ok()?;
    if (flags & !ALLOWED_FLAGS) != 0 || start > subject.len() {
        return None;
    }
    // These fresh arrays contain only captures, scalar offsets and names.
    // No PHP code can run until the caller publishes the result, so both
    // cache hits and native searches can borrow the pattern throughout.
    with_cached_pattern(vm, regex, |g, pce| {
        // A borrowed slice has no UTF-8 validation flag. For long UTF
        // subjects use match_impl's string owner so successive offsets
        // do not repeatedly scan the whole subject for ASCII.
        if pce.utf() && subject.len() > CACHED_SUBJECT {
            return None;
        }
        let options = pce.match_options(subject);
        let (index, cached) = g.probe_match(pce, subject, options, start);
        match cached.map(|r| r.for_captures(pce)) {
            Some(ShortResult::Miss) => return Some((Zval::Long(0), ZArray::new())),
            Some(ShortResult::Captures(hit)) => {
                if hit.len == 2 && (pce.capture_count == 0 || flags & PREG_UNMATCHED_AS_NULL == 0) {
                    let [a, b, ..] = hit.offsets;
                    let row = whole_match(subject, usize::from(a), usize::from(b), flags);
                    return Some((Zval::Long(1), row));
                }
                let pairs = hit.offsets[..usize::from(hit.len)].as_chunks::<2>().0;
                if flags == 0 && pce.name_count == 0 {
                    // Read only the live byte pairs into the packed buckets.
                    // Interior holes use the empty string, trailing holes
                    // have already been omitted by the native search.
                    let row = ZArray::from_exact_values(pairs.iter().map(|&[a, b]| {
                        if a == u8::MAX {
                            Zval::Str(ZStr::interned_empty())
                        } else {
                            substr(subject, usize::from(a), usize::from(b))
                        }
                    }));
                    return Some((Zval::Long(1), row));
                }
                // Named and offset captures can also consume packed pairs
                // directly, without expanding a fixed-size native ovector.
                let offsets = pairs
                    .iter()
                    .map(|&[a, b]| (ShortCaptures::unpack(a), ShortCaptures::unpack(b)));
                let row = capture_groups(vm, subject, offsets, pce, None, flags);
                return Some((Zval::Long(1), row));
            }
            _ => {}
        }
        let mut m = Matcher::with_context(pce, subject, g.context());
        let rc = m.first(start, options);
        if rc == PCRE2_ERROR_NOMATCH {
            if let Some(i) = index {
                g.store_match(i, pce, subject, ShortResult::Miss);
            }
            return Some((Zval::Long(0), ZArray::new()));
        }
        if rc <= 0 {
            return None;
        }
        let ov = m.md.ov(rc);
        if ov[1] < ov[0] {
            return None;
        }
        let mark = m.md.mark();
        if let Some(i) = index
            && mark.is_none()
            && let Some(hit) = ShortCaptures::pack(ov)
        {
            g.store_match(i, pce, subject, ShortResult::Captures(hit));
        }
        Some((
            Zval::Long(1),
            subpat_array(vm, subject, ov, pce, mark, flags),
        ))
    })
}

impl<'a> Matcher<'a> {
    fn new(vm: &Vm, pce: &'a Pce, subject: &'a [u8]) -> Matcher<'a> {
        Self::with_context(pce, subject, mctx(vm))
    }

    /// Reuse only the first unanchored search. Later matches and anchored
    /// retries use live match data, including after a PHP callback reenters.
    fn start(
        vm: &Vm,
        pce: &'a Pce,
        subject: &'a ZStr,
        start: usize,
        options: u32,
    ) -> (Self, i32, Option<ShortCaptures>) {
        with_g(|g| {
            let g = &mut g.matches;
            g.select_limits(vm);
            let (slot, hit) = g.probe_match(pce, subject, options, start);
            Self::start_in(g, pce, subject, start, options, (slot, hit.copied()))
        })
    }

    fn start_in(
        g: &mut MatchState,
        pce: &'a Pce,
        subject: &'a ZStr,
        start: usize,
        options: u32,
        (index, first): (Option<MatchSlot>, Option<ShortResult>),
    ) -> (Self, i32, Option<ShortCaptures>) {
        let first = first.map(|r| r.for_captures(pce));
        let mut matcher = Self::with_context(pce, subject, g.context());
        match first {
            Some(ShortResult::Miss) => return (matcher, PCRE2_ERROR_NOMATCH, None),
            Some(ShortResult::Captures(hit)) => {
                return (matcher, i32::from(hit.len) / 2, Some(hit));
            }
            _ => {}
        }
        let count = matcher.first(start, options);
        // A predicate can be upgraded to captures. Preserve complete
        // replacement runs, which could cover several matches.
        if let Some(i) = index
            && !matches!(first, Some(ShortResult::Spans { .. }))
            && let Some(result) = matcher.md.short_result(count)
        {
            g.store_match(i, pce, subject, result);
        }
        (matcher, count, None)
    }

    fn with_context(
        pce: &'a Pce,
        subject: &'a [u8],
        mctx: *mut pcre2_match_context_8,
    ) -> Matcher<'a> {
        Matcher {
            pce,
            md: MatchData::new(pce),
            mctx,
            // Give native searches a readable address even for an empty slice.
            subject: if subject.is_empty() {
                c"".to_bytes()
            } else {
                subject
            },
        }
    }
    fn pcre_match(&mut self, start: usize, options: u32) -> i32 {
        unsafe {
            pcre2_match_8(
                self.pce.re,
                self.subject.as_ptr(),
                self.subject.len(),
                start,
                options,
                self.md.md,
                self.mctx,
            )
        }
    }
    fn jit_match(&mut self, start: usize) -> i32 {
        unsafe {
            pcre2_jit_match_8(
                self.pce.re,
                self.subject.as_ptr(),
                self.subject.len(),
                start,
                PCRE2_NO_UTF_CHECK,
                self.md.md,
                self.mctx,
            )
        }
    }
    /// The first match of a loop: JIT fast path unless a UTF check is needed.
    fn first(&mut self, start: usize, options: u32) -> i32 {
        if self.pce.jit && options != 0 {
            self.jit_match(start)
        } else {
            self.pcre_match(start, options)
        }
    }
    /// Subsequent matches.
    fn next(&mut self, start: usize) -> i32 {
        if self.pce.jit {
            if start > self.subject.len() {
                return PCRE2_ERROR_BADOFFSET;
            }
            self.jit_match(start)
        } else {
            self.pcre_match(start, PCRE2_NO_UTF_CHECK)
        }
    }
    fn retry_nonempty(&mut self, start: usize) -> i32 {
        self.pcre_match(
            start,
            PCRE2_NO_UTF_CHECK | PCRE2_NOTEMPTY_ATSTART | PCRE2_ANCHORED,
        )
    }
}

thread_local! {
    // add_offset_pair shares two ordinary COW arrays for this request.
    // Neither owner belongs to the persistent compiled-pattern cache.
    static UNMATCHED_PAIRS: RefCell<[Option<ArrayHandle>; 2]> = const { RefCell::new([None, None]) };
}

/// Release request-local matches before reusing this thread.
pub fn reset() {
    UNMATCHED_PAIRS.set([None, None]);
    G.with(|g| {
        if let Some(globals) = &mut g.borrow_mut().globals {
            globals.patterns.recent.fill_with(Default::default);
            globals.matches.short_matches.fill_with(Default::default);
        }
    });
}

fn is_known_valid_utf8(s: &ZStr, start: usize) -> bool {
    s.known_utf8() && (start == s.len() || s[start] & 0xc0 != 0x80)
}

// Only a successful /u search starting at zero proves the whole string.
// The shared header invalidates this flag on writes, without retaining a
// PHP reference or forcing subsequent byte writes through COW.
fn remember_valid_utf8(s: &ZStr) {
    if !s.is_interned() && !s.known_utf8() {
        s.rc().mark_checked_utf8();
    }
}

fn substr(s: &[u8], a: usize, b: usize) -> Zval {
    if b < a {
        // `populate_match_value_str` subtracts the PCRE2 offsets in size_t.
        // `end < start` wraps to a huge length, and `string_safe_falloc`
        // dies in `mm_panic` (`SIZE_MAX * 1 + 32`, no Fatal error line).
        let len = b.wrapping_sub(a);
        let overhead = (24u64 + 1 + 7) & !7;
        if len.checked_add(overhead as usize).is_none() {
            eprintln!("Possible integer overflow in memory allocation ({len} * 1 + {overhead})");
            std::process::abort();
        }
    }
    // populate_match_value_str uses STRINGL_FAST for captures and split
    // pieces, including the text in an offset pair.
    Zval::Str(ZStr::from_slice_fast(&s[a..b]))
}

fn match_value(s: &[u8], a: usize, b: usize, unmatched_as_null: bool) -> Zval {
    if a == PCRE2_UNSET {
        if unmatched_as_null {
            Zval::Null
        } else {
            Zval::Str(ZStr::interned_empty())
        }
    } else {
        substr(s, a, b)
    }
}

fn add_named(ht: &mut ZArray, name: &ZStr, val: Zval, unmatched: bool) {
    // PCRE2 group names cannot start with a decimal digit.
    let k = Key::Str(name.clone());
    if unmatched {
        ht.lookup_or_insert(k, val);
    } else {
        ht.set(k, val);
    }
}

fn offset_pair(vm: &Vm, s: &[u8], a: usize, b: usize, unmatched_as_null: bool) -> Zval {
    if a == PCRE2_UNSET {
        return UNMATCHED_PAIRS.with_borrow_mut(|pairs| {
            let slot = &mut pairs[usize::from(unmatched_as_null)];
            if let Some(pair) = slot {
                return Zval::Arr(pair.clone());
            }
            let value = match_value(s, a, b, unmatched_as_null);
            let pair = ArrayHandle::new(ZArray::from_exact_values(
                [value, Zval::Long(-1)].into_iter(),
            ));
            // During shutdown an existing pair remains usable, but a
            // first use must not install a new request owner.
            if !vm.main_finished {
                *slot = Some(pair.clone());
            }
            Zval::Arr(pair)
        });
    }
    matched_pair(s, a, b)
}

#[inline]
fn matched_pair(s: &[u8], a: usize, b: usize) -> Zval {
    Zval::arr(ZArray::from_exact_values(
        [substr(s, a, b), Zval::Long(a as i64)].into_iter(),
    ))
}

#[inline]
fn whole_match(s: &[u8], a: usize, b: usize, flags: i64) -> ZArray {
    ZArray::from_exact_values(std::iter::once_with(|| {
        if flags & PREG_OFFSET_CAPTURE != 0 {
            matched_pair(s, a, b)
        } else {
            substr(s, a, b)
        }
    }))
}

#[inline]
fn subpat_array(
    vm: &Vm,
    s: &[u8],
    ov: &[usize],
    pce: &Pce,
    mark: Option<&[u8]>,
    flags: i64,
) -> ZArray {
    // Capture zero always participated. Omitted trailing groups need
    // neither a name table nor extra buckets unless nulls are requested.
    if let [a, b] = *ov
        && mark.is_none()
        && (pce.capture_count == 0 || flags & PREG_UNMATCHED_AS_NULL == 0)
    {
        return whole_match(s, a, b, flags);
    }
    if flags & (PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL) == 0
        && pce.name_count == 0
        && mark.is_none()
    {
        // Only participating groups and interior holes are published.
        // Walk offset pairs directly into the final packed buckets.
        return ZArray::from_exact_values(
            ov.as_chunks::<2>()
                .0
                .iter()
                .map(|&[a, b]| match_value(s, a, b, false)),
        );
    }
    let pairs = ov.as_chunks::<2>().0.iter().map(|&[a, b]| (a, b));
    capture_groups(vm, s, pairs, pce, mark, flags)
}

fn capture_groups(
    vm: &Vm,
    s: &[u8],
    mut pairs: impl ExactSizeIterator<Item = (usize, usize)>,
    pce: &Pce,
    mark: Option<&[u8]>,
    flags: i64,
) -> ZArray {
    let names = (pce.name_count > 0).then(|| pce.subpats_table());
    let count = pairs.len();
    let offset_capture = flags & PREG_OFFSET_CAPTURE != 0;
    let unmatched_as_null = flags & PREG_UNMATCHED_AS_NULL != 0;
    let len = if unmatched_as_null {
        pce.capture_count as usize + 1
    } else {
        count
    };
    let value = |(a, b)| {
        if offset_capture {
            offset_pair(vm, s, a, b, unmatched_as_null)
        } else {
            match_value(s, a, b, unmatched_as_null)
        }
    };
    // An optional named group beyond the last published capture does not
    // make the result mixed. Otherwise start with a hash table so capture
    // zero and any leading numeric groups never need to move from packed
    // storage. Count only published names, including unmatched nulls.
    let named = names.map_or(0, |names| names.published(len));
    let packed = named == 0 && mark.is_none();
    if packed && len == count {
        return ZArray::from_exact_values(pairs.map(value));
    }
    let offsets = (0..len).map(|_| pairs.next().unwrap_or((PCRE2_UNSET, PCRE2_UNSET)));
    if packed {
        return ZArray::from_exact_values(offsets.map(value));
    }
    // Named entries precede their numeric aliases. Duplicate names keep
    // the participating capture if a later alternative did not match.
    let mut ht = ZArray::from_unique_str_keys(len + named + usize::from(mark.is_some()), []);
    for (i, pair) in offsets.enumerate() {
        let v = value(pair);
        if let Some(n) = names.and_then(|n| n.groups[i].as_ref()) {
            add_named(&mut ht, n, v.clone(), pair.0 == PCRE2_UNSET);
        }
        // Group numbers are consecutive and cannot collide with a name.
        // Probe the mixed table once, including for capture zero.
        ht.lookup_or_insert(Key::Int(i as i64), v);
    }
    if let Some(m) = mark {
        ht.set(Key::Str(ZStr::from("MARK")), Zval::Str(ZStr::from_slice(m)));
    }
    ht
}

fn set_ref(v: &Zval, val: Zval) {
    if let Zval::Ref(r) = v {
        r.set(val);
    }
}

fn preg_match(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_match(vm, args, false)
}
pub(crate) fn preg_match_all(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_match(vm, args, true)
}

fn str_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> ZStr {
    match arg(args, i) {
        Zval::Str(s) => s,
        v => vm.to_zstr(&v).unwrap_or_default(),
    }
}

fn long_arg(args: &CallArgs, i: usize, def: i64) -> i64 {
    if has_arg(args, i) {
        to_long(&arg(args, i))
    } else {
        def
    }
}

/// `php_do_pcre_match`.
fn do_match(vm: &mut Vm, args: &mut CallArgs, global: bool) -> Zval {
    let regex = str_arg(vm, args, 0);
    let subject = str_arg(vm, args, 1);
    let flags = long_arg(args, 3, 0);
    let start_offset = long_arg(args, 4, 0);
    let Some(pce) = get_compiled(vm, &regex) else {
        return Zval::Bool(false);
    };
    if start_offset == i64::MIN {
        vm.arg_value_error(5, &format!("must be greater than {}", i64::MIN));
        return Zval::Null;
    }
    let subpats = args.reference_at(2).map(Zval::Ref);
    match_impl(
        vm,
        &pce,
        &subject,
        subpats.as_ref(),
        global,
        flags,
        start_offset,
    )
}

/// `php_pcre_match_impl`.
fn match_impl(
    vm: &mut Vm,
    pce: &Pce,
    subject_str: &ZStr,
    subpats: Option<&Zval>,
    global: bool,
    flags: i64,
    start_offset: i64,
) -> Zval {
    let subject: &[u8] = subject_str;
    if let Some(sp) = subpats {
        // try_array_init releases the old payload with the untyped
        // output set to null. A destructor can read it or reenter PCRE.
        let empty = Zval::new_arr();
        if let Zval::Ref(r) = sp
            && !r.has_sources()
        {
            drop(r.set(Zval::Null));
            if crate::object::dtors_pending() {
                vm.run_dtors_safe();
            }
        }
        set_ref(sp, empty);
    }
    let mut subpats_order = if global { PREG_PATTERN_ORDER } else { 0 };
    let (offset_capture, unmatched_as_null) = (
        flags & PREG_OFFSET_CAPTURE != 0,
        flags & PREG_UNMATCHED_AS_NULL != 0,
    );
    if flags & 0xff != 0 {
        subpats_order = flags & 0xff;
        if (global && !(PREG_PATTERN_ORDER..=PREG_SET_ORDER).contains(&subpats_order))
            || (!global && subpats_order != 0)
        {
            vm.arg_value_error(4, "must be a PREG_* constant");
            return Zval::Null;
        }
    }
    let len = subject.len();
    let mut start2: usize = if start_offset < 0 {
        if start_offset.unsigned_abs() as usize <= len {
            len - start_offset.unsigned_abs() as usize
        } else {
            0
        }
    } else {
        start_offset as usize
    };
    if start2 > len {
        handle_exec_error(vm, PCRE2_ERROR_BADOFFSET);
        return Zval::Bool(false);
    }
    let num_subpats = pce.capture_count as usize + 1;
    let mut matched: i64 = 0;
    vm.ext.preg_last_error = PHP_PCRE_NO_ERROR;
    let mut match_sets: Option<Vec<ZArray>> =
        if global && subpats.is_some() && subpats_order == PREG_PATTERN_ORDER {
            Some((0..num_subpats).map(|_| ZArray::new()).collect())
        } else {
            None
        };
    let mut marks: Option<ZArray> = None;
    let mut result = ZArray::new();
    let orig_start = start2;
    let options = if pce.utf() && !is_known_valid_utf8(subject_str, orig_start) {
        0
    } else {
        PCRE2_NO_UTF_CHECK
    };
    let (mut m, mut count, mut cached) = Matcher::start(vm, pce, subject_str, start2, options);
    'outer: loop {
        if count >= 0 {
            if count == 0 {
                vm.notice(format!(
                    "{}(): Matched, but too many substrings",
                    vm.current_function_name()
                ));
                count = num_subpats as i32;
            }
            loop {
                // matched:
                matched += 1;
                let saved = cached.take().map(ShortCaptures::expand);
                let (ov, mark) = m.md.captures(count, saved.as_ref(), subpats.is_some());
                if subpats.is_some() {
                    if ov[1] < ov[0] {
                        fwarn(vm, b"Get subpatterns list failed");
                        return Zval::Bool(false);
                    }
                    let cnt = count as usize;
                    if global {
                        if subpats_order == PREG_PATTERN_ORDER {
                            let sets = match_sets.as_mut().unwrap();
                            for i in 0..cnt {
                                if offset_capture {
                                    sets[i].push(offset_pair(
                                        vm,
                                        subject,
                                        ov[2 * i],
                                        ov[2 * i + 1],
                                        unmatched_as_null,
                                    ));
                                } else {
                                    sets[i].push(match_value(
                                        subject,
                                        ov[2 * i],
                                        ov[2 * i + 1],
                                        unmatched_as_null,
                                    ));
                                }
                            }
                            if let Some(mk) = mark {
                                marks
                                    .get_or_insert_with(ZArray::new)
                                    .set(Key::Int(matched - 1), Zval::Str(ZStr::from_slice(mk)));
                            }
                            for set in sets.iter_mut().take(num_subpats).skip(cnt) {
                                if offset_capture {
                                    set.push(offset_pair(
                                        vm,
                                        subject,
                                        PCRE2_UNSET,
                                        PCRE2_UNSET,
                                        unmatched_as_null,
                                    ));
                                } else if unmatched_as_null {
                                    set.push(Zval::Null);
                                } else {
                                    set.push(Zval::Str(ZStr::interned_empty()));
                                }
                            }
                        } else {
                            let rs = subpat_array(vm, subject, ov, pce, mark, flags);
                            result.push(Zval::arr(rs));
                        }
                    } else {
                        result = subpat_array(vm, subject, ov, pce, mark, flags);
                        break 'outer;
                    }
                }
                start2 = ov[1];
                if start2 == ov[0] {
                    count = m.retry_nonempty(start2);
                    if count >= 0 {
                        if global {
                            continue;
                        } else {
                            break 'outer;
                        }
                    } else if count == PCRE2_ERROR_NOMATCH {
                        if start2 < len {
                            start2 += pce.unit_len(subject, start2);
                        } else {
                            break 'outer;
                        }
                    } else {
                        handle_exec_error(vm, count);
                        break 'outer;
                    }
                }
                break;
            }
        } else if count == PCRE2_ERROR_NOMATCH {
            break;
        } else {
            handle_exec_error(vm, count);
            break;
        }
        if !global {
            break;
        }
        count = m.next(start2);
    }
    if let Some(sp) = subpats {
        if let Some(sets) = match_sets {
            let names = (pce.name_count > 0).then(|| pce.subpats_table());
            for (i, set) in sets.into_iter().enumerate() {
                let w = Zval::arr(set);
                if let Some(Some(n)) = names.map(|n| &n.groups[i]) {
                    result.set(Key::Str(n.clone()), w.clone());
                }
                result.push(w);
            }
            if let Some(mk) = marks {
                result.set(Key::Str(ZStr::from("MARK")), Zval::arr(mk));
            }
        }
        set_ref(sp, Zval::arr(result));
    }
    if vm.ext.preg_last_error == PHP_PCRE_NO_ERROR {
        if pce.utf() && orig_start == 0 {
            remember_valid_utf8(subject_str);
        }
        Zval::Long(matched)
    } else {
        Zval::Bool(false)
    }
}

/// `preg_get_backref`: parses `\n`, `$n`, `${n}` at `w`.
fn get_backref(r: &[u8], w: usize) -> Option<(usize, usize)> {
    let at = |i: usize| r.get(i).copied().unwrap_or(0);
    if at(w + 1) == 0 {
        return None;
    }
    let mut walk = w;
    let mut in_brace = false;
    if at(walk) == b'$' && at(walk + 1) == b'{' {
        in_brace = true;
        walk += 1;
    }
    walk += 1;
    let mut backref;
    if at(walk).is_ascii_digit() {
        backref = (at(walk) - b'0') as usize;
        walk += 1;
    } else {
        return None;
    }
    if at(walk).is_ascii_digit() {
        backref = backref * 10 + (at(walk) - b'0') as usize;
        walk += 1;
    }
    if in_brace {
        if at(walk) != b'}' {
            return None;
        }
        walk += 1;
    }
    Some((backref, walk))
}

enum Repl<'a> {
    Str(&'a [u8]),
    Func(crate::vm::calls::CallbackInvoker<'a, 1>, i64),
}

/// Keep short literal and callback output local until the final length is
/// known. No callback return value is retained across another invocation.
/// Backreferences need truncation and start in the growable buffer.
enum ReplacementOutput {
    Unchanged,
    Short {
        bytes: [u8; CACHED_SUBJECT],
        len: usize,
    },
    Buffer(ByteBuffer),
}

impl ReplacementOutput {
    fn buffer(&mut self) -> &mut ByteBuffer {
        match self {
            Self::Buffer(out) => return out,
            Self::Unchanged => *self = Self::Buffer(ByteBuffer::new()),
            Self::Short { bytes, len } => {
                *self = Self::Buffer(ByteBuffer::from_slice(&bytes[..*len]));
            }
        }
        let Self::Buffer(out) = self else {
            unreachable!()
        };
        out
    }

    fn append(&mut self, piece: &[u8], replacement: &[u8], tail_len: usize) -> Option<()> {
        let added = piece.len().checked_add(replacement.len())?;
        // Only the prefix needs staging. Even a long unmodified tail can
        // go straight into the final allocation when this is the last hit.
        if matches!(self, Self::Unchanged)
            && added <= CACHED_SUBJECT
            && crate::mem::has_string_result_headroom(added.saturating_add(tail_len))
        {
            *self = Self::Short {
                bytes: [0; CACHED_SUBJECT],
                len: 0,
            };
        }
        if let Self::Short { bytes, len } = self
            && added <= bytes.len() - *len
        {
            let mid = *len + piece.len();
            super::string::copy_short_span(&mut bytes[*len..mid], piece);
            *len += added;
            super::string::copy_short_span(&mut bytes[mid..*len], replacement);
            return Some(());
        }
        if let Self::Short { bytes, len } = self {
            // Allocate the grown buffer once when the next match spills.
            let capacity = len.checked_add(added)?.checked_mul(2)?;
            if crate::mem::demand_string_bytes(capacity) {
                return None;
            }
            let mut out = ByteBuffer::with_capacity(capacity);
            if crate::mem::overflow_pending() {
                return None;
            }
            out.extend_from_slice(&bytes[..*len]);
            *self = Self::Buffer(out);
        }
        let out = self.buffer();
        let required = out.len().checked_add(added)?;
        if out.capacity() == 0 || required > out.capacity() {
            let capacity = required.saturating_mul(2);
            if out.capacity() == 0 && crate::mem::demand_string_bytes(capacity) {
                return None;
            }
            out.reserve_exact(capacity - out.len());
            if crate::mem::overflow_pending() {
                return None;
            }
        }
        out.extend_from_slice(piece);
        out.extend_from_slice(replacement);
        Some(())
    }

    fn finish(self, subject: &ZStr, last_end: usize) -> Option<ZStr> {
        let tail = &subject[last_end..];
        match self {
            Self::Unchanged => Some(subject.clone()),
            Self::Short { bytes, len } => {
                let out = ZStr::concat_bytes(&bytes[..len], tail, len == 0 && tail.is_empty());
                (!crate::mem::overflow_pending()).then_some(out)
            }
            Self::Buffer(mut out) => {
                if tail.len() > out.capacity() - out.len() {
                    out.reserve_exact(tail.len());
                }
                out.extend_from_slice(tail);
                if crate::mem::overflow_pending() {
                    return None;
                }
                if out.len() != out.capacity() {
                    out.shrink_to_fit();
                }
                Some(ZStr::from_buffer(out))
            }
        }
    }
}

fn replacement_text(vm: &mut Vm, value: Zval) -> Option<ZStr> {
    match value {
        Zval::Str(st) => Some(st),
        v => {
            let v = v.unref();
            if vm.exception.is_some() {
                None
            } else {
                vm.to_zstr(&v)
            }
        }
    }
}

/// `php_pcre_replace_impl` / `php_pcre_replace_func_impl`. None on error.
fn replace_impl(
    vm: &mut Vm,
    pce: &Pce,
    subject: &ZStr,
    repl: &Repl,
    limit: usize,
    replace_count: &mut usize,
) -> Option<ZStr> {
    vm.ext.preg_last_error = PHP_PCRE_NO_ERROR;
    let options = if pce.utf() { 0 } else { PCRE2_NO_UTF_CHECK };
    let first = Matcher::start(vm, pce, subject, 0, options);
    replace_matches(vm, subject, repl, limit, replace_count, first)
}

// Resolve the pattern and its first search under one cache borrow. Keep
// the owner in the caller's stack so callbacks can reenter and evict it.
fn replace_pattern(
    vm: &mut Vm,
    pattern: &ZStr,
    subject: &ZStr,
    repl: &Repl,
    limit: usize,
    rc: &mut usize,
) -> Option<ZStr> {
    let mut owner = None;
    let first = with_cached_pattern(vm, pattern, |g, pce| {
        let options = if pce.utf() { 0 } else { PCRE2_NO_UTF_CHECK };
        let (slot, hit) = g.probe_match(pce, subject, options, 0);
        // A clean miss needs neither a retained pattern nor match data.
        if matches!(hit, Some(ShortResult::Miss)) {
            return Some(None);
        }
        let probe = (slot, hit.copied());
        let pce = owner.insert(pce.clone());
        Some(Some(Matcher::start_in(g, pce, subject, 0, options, probe)))
    });
    if let Some(first) = first {
        return match first {
            None => Some(subject.clone()),
            Some(first) => replace_matches(vm, subject, repl, limit, rc, first),
        };
    }
    let pce = get_compiled(vm, pattern)?;
    replace_impl(vm, &pce, subject, repl, limit, rc)
}

fn replace_matches(
    vm: &mut Vm,
    subject: &ZStr,
    repl: &Repl,
    mut limit: usize,
    replace_count: &mut usize,
    (mut m, mut count, mut cached): (Matcher<'_>, i32, Option<ShortCaptures>),
) -> Option<ZStr> {
    if count == PCRE2_ERROR_NOMATCH || limit == 0 {
        return Some(subject.clone());
    }
    let pce = m.pce;
    let num_subpats = pce.capture_count as usize + 1;
    let s: &[u8] = subject;
    let slen = s.len();
    let mut result = ReplacementOutput::Unchanged;
    let mut last_end: usize = 0;
    let literal_replacement =
        matches!(repl, Repl::Str(r) if memchr::memchr2(b'\\', b'$', r).is_none());
    'search: loop {
        let mut piece = last_end;
        let mut start_offset;
        if count >= 0 && limit > 0 {
            if count == 0 {
                vm.notice(format!(
                    "{}(): Matched, but too many substrings",
                    vm.current_function_name()
                ));
                count = num_subpats as i32;
            }
            loop {
                // matched:
                let saved = cached.take().map(ShortCaptures::expand);
                let (ov, mark) =
                    m.md.captures(count, saved.as_ref(), matches!(repl, Repl::Func(..)));
                if ov[1] < ov[0] {
                    vm.ext.preg_last_error = PHP_PCRE_INTERNAL_ERROR;
                    return None;
                }
                *replace_count += 1;
                let cnt = count as usize;
                let piece_bytes = &s[piece..ov[0].max(piece)];
                match repl {
                    Repl::Str(r) if literal_replacement => {
                        result.append(piece_bytes, r, slen - ov[1])?;
                    }
                    Repl::Str(r) => {
                        let out = result.buffer();
                        out.extend_from_slice(piece_bytes);
                        let mut w = 0;
                        let mut walk_last = 0u8;
                        while w < r.len() {
                            let c = r[w];
                            if c == b'\\' || c == b'$' {
                                if walk_last == b'\\' {
                                    out.truncate(out.len().saturating_sub(1));
                                    out.push(c);
                                    w += 1;
                                    walk_last = 0;
                                    continue;
                                }
                                if let Some((br, nw)) = get_backref(r, w) {
                                    if br < cnt && ov[2 * br] != PCRE2_UNSET {
                                        out.extend_from_slice(&s[ov[2 * br]..ov[2 * br + 1]]);
                                    }
                                    w = nw;
                                    continue;
                                }
                            }
                            out.push(c);
                            w += 1;
                            walk_last = c;
                        }
                    }
                    Repl::Func(invoke, flags) => {
                        let r = if num_subpats == 1
                            && mark.is_none()
                            && flags & PREG_OFFSET_CAPTURE == 0
                            && let Some(value) =
                                vm.transform_single_capture(invoke, &s[ov[0]..ov[1]])
                        {
                            replacement_text(vm, value)
                        } else {
                            let a = subpat_array(vm, s, ov, pce, mark, *flags);
                            let value = invoke.invoke(vm, [Zval::arr(a)]);
                            let text = value.and_then(|v| replacement_text(vm, v));
                            // Both the callback and __toString can change limits
                            // without making a nested PCRE call. Refresh before
                            // the next search, including an empty-match retry.
                            m.mctx = mctx(vm);
                            text
                        };
                        match r {
                            Some(st) if vm.exception.is_none() => {
                                let end = ov[1];
                                let tail = &s[end..];
                                // The first nonempty hit can finish directly in
                                // the result owner. Run the usual lookahead
                                // after reentry, never across another callback.
                                if matches!(result, ReplacementOutput::Unchanged)
                                    && end > ov[0]
                                    && let Some(len) =
                                        (piece_bytes.len() + tail.len()).checked_add(st.len())
                                    && len > 0
                                    && crate::mem::has_string_result_headroom(len)
                                {
                                    count = m.next(end);
                                    if count == PCRE2_ERROR_NOMATCH || limit == 1 {
                                        return Some(super::string::join_pair(
                                            piece_bytes,
                                            &st,
                                            tail,
                                            len,
                                        ));
                                    }
                                    result.append(piece_bytes, &st, tail.len())?;
                                    if crate::mem::overflow_pending() {
                                        return None;
                                    }
                                    limit -= 1;
                                    last_end = end;
                                    continue 'search;
                                }
                                result.append(piece_bytes, &st, tail.len())?;
                            }
                            _ => {
                                handle_exec_error(vm, count);
                                return None;
                            }
                        }
                    }
                };
                if crate::mem::overflow_pending() {
                    return None;
                }
                limit -= 1;
                start_offset = ov[1];
                last_end = ov[1];
                if start_offset == ov[0] {
                    count = m.retry_nonempty(start_offset);
                    piece = start_offset;
                    if count >= 0 && limit > 0 {
                        continue;
                    } else if count == PCRE2_ERROR_NOMATCH || limit == 0 {
                        if start_offset < slen {
                            start_offset += pce.unit_len(s, piece);
                        } else {
                            return result.finish(subject, last_end);
                        }
                    } else {
                        handle_exec_error(vm, count);
                        return None;
                    }
                }
                break;
            }
        } else if count == PCRE2_ERROR_NOMATCH || limit == 0 {
            return result.finish(subject, last_end);
        } else {
            handle_exec_error(vm, count);
            return None;
        }
        count = m.next(start_offset);
    }
}

fn limit_of(l: i64) -> usize {
    l as usize
}

/// `php_pcre_replace` for one pattern string; aborts on a pending exception.
fn pcre_replace(
    vm: &mut Vm,
    regex: &ZStr,
    subject: &ZStr,
    repl: &Repl,
    limit: usize,
    rc: &mut usize,
) -> Option<ZStr> {
    if vm.exception.is_some() {
        return None;
    }
    replace_pattern(vm, regex, subject, repl, limit, rc)
}

/// `php_replace_in_subject`.
fn replace_in_subject(
    vm: &mut Vm,
    regex: &Zval,
    replace: &Zval,
    subject: ZStr,
    limit: usize,
    rc: &mut usize,
) -> Option<ZStr> {
    match regex {
        Zval::Arr(rx) => {
            let mut subject = subject;
            let reps: Option<Vec<Zval>> = match replace {
                Zval::Arr(ra) => Some(ra.map_entries(|_, value| value.clone())),
                _ => None,
            };
            let rep_str = match replace {
                Zval::Arr(_) => None,
                v => Some(vm.to_zstr(v).unwrap_or_default()),
            };
            let mut ri = 0;
            for entry in rx.entry_cursors() {
                let Some(value) = entry.query(|_, v| v.deref()) else {
                    continue;
                };
                let re_s = vm.to_zstr(&value).unwrap_or_default();
                drop(value);
                let rs = match &reps {
                    Some(r) => {
                        let v = r.get(ri).cloned();
                        ri += 1;
                        match v {
                            Some(v) => vm.to_zstr(&v.deref()).unwrap_or_default(),
                            None => ZStr::empty(),
                        }
                    }
                    None => rep_str.clone().unwrap(),
                };
                subject = pcre_replace(vm, &re_s, &subject, &Repl::Str(&rs), limit, rc)?;
            }
            Some(subject)
        }
        _ => {
            if let (Zval::Str(pattern), Zval::Str(text)) = (regex, replace) {
                return pcre_replace(vm, pattern, &subject, &Repl::Str(text), limit, rc);
            }
            let re_s = vm.to_zstr(regex).unwrap_or_default();
            let rs = vm.to_zstr(replace).unwrap_or_default();
            pcre_replace(vm, &re_s, &subject, &Repl::Str(&rs), limit, rc)
        }
    }
}

fn preg_replace_common(vm: &mut Vm, args: &mut CallArgs, is_filter: bool) -> Zval {
    let [regex, replace, subject] = args.deref_prefix();
    let limit = limit_of(long_arg(args, 3, -1));
    // Direct builtin calls arrive here without the pending-call probe.
    // Only complete runs can supply both the result and the output count.
    if limit == usize::MAX
        && vm.exception.is_none()
        && let (Zval::Str(pattern), Zval::Str(text), Zval::Str(input)) =
            (&regex, &replace, &subject)
        && input.len() <= CACHED_SUBJECT
        && let Some((result, count)) = cached_literal_replace(vm, pattern, text, input)
    {
        args.write_reference(4, Zval::Long(count as i64));
        return if is_filter && count == 0 {
            Zval::Null
        } else {
            Zval::Str(result)
        };
    }
    if matches!(replace, Zval::Arr(_)) && !matches!(regex, Zval::Arr(_)) {
        vm.arg_type_error(
            1,
            "must be of type array when argument #2 ($replacement) is an array, string given",
        );
        return Zval::Null;
    }
    let mut rc: usize = 0;
    let ret = match &subject {
        Zval::Arr(sa) => {
            let mut out = ZArray::new();
            for entry in sa.entry_cursors() {
                let Some(k) = entry.key_read() else { continue };
                let old = rc;
                let Some(value) = entry.query(|_, v| v.deref()) else {
                    continue;
                };
                let sv = vm.to_zstr(&value).unwrap_or_default();
                drop(value);
                if let Some(r) = replace_in_subject(vm, &regex, &replace, sv, limit, &mut rc)
                    && (!is_filter || rc > old)
                {
                    out.set(k.clone(), Zval::Str(r));
                }
            }
            Zval::arr(out)
        }
        v => {
            let sv = vm.to_zstr(v).unwrap_or_default();
            match replace_in_subject(vm, &regex, &replace, sv, limit, &mut rc) {
                Some(r) if !is_filter || rc > 0 => Zval::Str(r),
                _ => Zval::Null,
            }
        }
    };
    args.write_reference(4, Zval::Long(rc as i64));
    ret
}

pub(crate) fn preg_replace(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    preg_replace_common(vm, args, false)
}
fn preg_filter(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    preg_replace_common(vm, args, true)
}

/// `php_replace_in_subject_func`.
fn replace_in_subject_func(
    vm: &mut Vm,
    regex: &Zval,
    repl: &Repl,
    subject: ZStr,
    limit: usize,
    rc: &mut usize,
) -> Option<ZStr> {
    match regex {
        Zval::Arr(rx) => {
            let mut subject = subject;
            for entry in rx.entry_cursors() {
                let Some(value) = entry.query(|_, v| v.deref()) else {
                    continue;
                };
                let re_s = vm.to_zstr(&value)?;
                drop(value);
                subject = replace_pattern(vm, &re_s, &subject, repl, limit, rc)?;
            }
            Some(subject)
        }
        Zval::Str(re_s) => replace_pattern(vm, re_s, &subject, repl, limit, rc),
        _ => None,
    }
}

/// `php_preg_replace_func_impl`.
fn preg_replace_func_impl(
    vm: &mut Vm,
    regex: &Zval,
    repl: &Repl,
    subject: &Zval,
    limit: i64,
    rc: &mut usize,
) -> Zval {
    let limit = limit_of(limit);
    match subject {
        Zval::Arr(sa) => {
            let mut out = ZArray::new();
            for entry in sa.entry_cursors() {
                let Some(k) = entry.key_read() else { continue };
                let Some(value) = entry.query(|_, v| v.deref()) else {
                    continue;
                };
                let Some(sv) = vm.to_zstr(&value) else { break };
                drop(value);
                if let Some(r) = replace_in_subject_func(vm, regex, repl, sv, limit, rc) {
                    out.set(k.clone(), Zval::Str(r));
                }
            }
            Zval::arr(out)
        }
        Zval::Str(s) => match replace_in_subject_func(vm, regex, repl, s.clone(), limit, rc) {
            Some(r) => Zval::Str(r),
            None => Zval::Null,
        },
        _ => Zval::Null,
    }
}

pub(crate) fn preg_replace_callback(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // ZPP appends literal defaults to args. Only supplied slots (including
    // named argument gaps) can contain a count reference. Avoid promoting a
    // default null to an escaping read on every replacement.
    let supplied = vm.frame().num_args;
    let inputs = args.deref_prefix();
    let limit = if supplied > 3 {
        long_arg(args, 3, -1)
    } else {
        -1
    };
    let flags = if supplied > 5 {
        long_arg(args, 5, 0)
    } else {
        0
    };
    replace_callback_values(vm, inputs, limit, flags, (supplied > 4).then_some(args))
}

// Only the optional output needs the live argument store after reentry.
pub(crate) fn replace_callback_values(
    vm: &mut Vm,
    [regex, cb, subject]: [Zval; 3],
    limit: i64,
    flags: i64,
    count: Option<&CallArgs>,
) -> Zval {
    let mut rc = 0usize;
    let mut fallback = None;
    let Some(callback) = vm.resolve_fixed_callback(&cb, &mut fallback, |_| false) else {
        return Zval::Null;
    };
    // A scalar pair needs no array cursors or per-subject pattern dispatch.
    // Keep the subject owner through reentry just as the array path does.
    let repl = Repl::Func(callback.invoker(), flags);
    let r = match (&regex, &subject) {
        (Zval::Str(pattern), Zval::Str(text)) => {
            replace_pattern(vm, pattern, text, &repl, limit_of(limit), &mut rc)
                .map_or(Zval::Null, Zval::Str)
        }
        _ => preg_replace_func_impl(vm, &regex, &repl, &subject, limit, &mut rc),
    };
    if let Some(args) = count {
        args.write_reference(4, Zval::Long(rc as i64));
    }
    r
}

fn preg_replace_callback_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let pattern = match arg(args, 0) {
        Zval::Arr(a) => a,
        _ => return Zval::Null,
    };
    let mut subject = arg(args, 1);
    let limit = long_arg(args, 2, -1);
    let flags = long_arg(args, 4, 0);
    let mut rc = 0usize;
    for entry in pattern.entry_cursors() {
        let Some(k) = entry.key_read() else { continue };
        let Key::Str(re) = &*k else {
            vm.arg_type_error(1, "must contain only string patterns as keys");
            return Zval::Null;
        };
        let Some(cb) = entry.query(|_, cb| cb.deref()) else {
            continue;
        };
        if !vm.is_callable(&cb, None) {
            vm.arg_type_error(1, "must contain only valid callbacks");
            return Zval::Null;
        }
        let mut fallback = None;
        let Some(callback) = vm.resolve_fixed_callback(&cb, &mut fallback, |_| false) else {
            return Zval::Null;
        };
        let repl = Repl::Func(callback.invoker(), flags);
        let r = preg_replace_func_impl(vm, &Zval::Str(re.clone()), &repl, &subject, limit, &mut rc);
        if r.is_null() {
            return Zval::Null;
        }
        subject = r;
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    args.write_reference(3, Zval::Long(rc as i64));
    subject
}

fn preg_split(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let regex = str_arg(vm, args, 0);
    let subject = str_arg(vm, args, 1);
    let limit_val = long_arg(args, 2, -1);
    let flags = long_arg(args, 3, 0);
    let Some(pce) = get_compiled(vm, &regex) else {
        return Zval::Bool(false);
    };
    split_impl(vm, &pce, &subject, limit_val, flags)
}

/// `php_pcre_split_impl`.
fn split_impl(vm: &mut Vm, pce: &Pce, subject: &ZStr, mut limit_val: i64, flags: i64) -> Zval {
    let no_empty = flags & PREG_SPLIT_NO_EMPTY != 0;
    let delim_capture = flags & PREG_SPLIT_DELIM_CAPTURE != 0;
    let offset_capture = flags & PREG_SPLIT_OFFSET_CAPTURE != 0;
    let s: &[u8] = subject;
    let slen = s.len();
    let mut out = ZArray::new();
    let mut last_match_offset = 0usize;
    vm.ext.preg_last_error = PHP_PCRE_NO_ERROR;
    let add_piece = |vm: &Vm, out: &mut ZArray, a: usize, b: usize| {
        if offset_capture {
            out.push(offset_pair(vm, s, a, b, false));
        } else {
            out.push(substr(s, a, b));
        }
    };
    let skip = if limit_val == -1 {
        false
    } else if limit_val == 0 {
        limit_val = -1;
        false
    } else {
        limit_val <= 1
    };
    if !skip {
        let mut m = Matcher::new(vm, pce, s);
        let options = if pce.utf() { 0 } else { PCRE2_NO_UTF_CHECK };
        let mut start_offset;
        let mut count = m.first(0, options);
        'outer: loop {
            if count >= 0 {
                if count == 0 {
                    vm.notice(format!(
                        "{}(): Matched, but too many substrings",
                        vm.current_function_name()
                    ));
                    count = pce.capture_count as i32 + 1;
                }
                loop {
                    let ov = m.md.ov(count);
                    if ov[1] < ov[0] {
                        vm.ext.preg_last_error = PHP_PCRE_INTERNAL_ERROR;
                        break 'outer;
                    }
                    if !no_empty || ov[0] != last_match_offset {
                        add_piece(vm, &mut out, last_match_offset, ov[0]);
                        if limit_val != -1 {
                            limit_val -= 1;
                        }
                    }
                    if delim_capture {
                        for i in 1..count as usize {
                            if !no_empty || ov[2 * i] != ov[2 * i + 1] {
                                if offset_capture {
                                    out.push(offset_pair(vm, s, ov[2 * i], ov[2 * i + 1], false));
                                } else {
                                    out.push(match_value(s, ov[2 * i], ov[2 * i + 1], false));
                                }
                            }
                        }
                    }
                    start_offset = ov[1];
                    last_match_offset = ov[1];
                    if start_offset == ov[0] {
                        if limit_val != -1 && limit_val <= 1 {
                            break 'outer;
                        }
                        count = m.retry_nonempty(start_offset);
                        if count >= 0 {
                            continue;
                        } else if count == PCRE2_ERROR_NOMATCH {
                            if start_offset < slen {
                                start_offset += pce.unit_len(s, start_offset);
                            } else {
                                break 'outer;
                            }
                        } else {
                            handle_exec_error(vm, count);
                            break 'outer;
                        }
                    }
                    break;
                }
            } else if count == PCRE2_ERROR_NOMATCH {
                break;
            } else {
                handle_exec_error(vm, count);
                break;
            }
            if limit_val != -1 && limit_val <= 1 {
                break;
            }
            count = m.next(start_offset);
        }
        if vm.ext.preg_last_error != PHP_PCRE_NO_ERROR {
            return Zval::Bool(false);
        }
    }
    let start_offset = last_match_offset;
    if !no_empty || start_offset < slen {
        if offset_capture {
            out.push(offset_pair(vm, s, start_offset, slen, false));
        } else if start_offset == 0 {
            out.push(Zval::Str(subject.clone()));
        } else {
            out.push(substr(s, start_offset, slen));
        }
    }
    Zval::arr(out)
}

fn preg_quote(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let st = str_arg(vm, args, 0);
    if st.is_empty() {
        return Zval::empty_str();
    }
    let delim = match arg(args, 1) {
        Zval::Str(d) => d.first().copied().unwrap_or(0),
        _ => 0,
    };
    let mut out = Vec::with_capacity(st.len() + 8);
    let mut changed = false;
    for &c in st.iter() {
        match c {
            b'.' | b'\\' | b'+' | b'*' | b'?' | b'[' | b'^' | b']' | b'$' | b'(' | b')' | b'{'
            | b'}' | b'=' | b'!' | b'>' | b'<' | b'|' | b':' | b'-' | b'#' => {
                out.push(b'\\');
                out.push(c);
                changed = true;
            }
            0 => {
                out.extend_from_slice(b"\\000");
                changed = true;
            }
            _ => {
                if c == delim {
                    out.push(b'\\');
                    changed = true;
                }
                out.push(c);
            }
        }
    }
    if !changed {
        return Zval::Str(st);
    }
    Zval::Str(ZStr::new(out))
}

fn preg_grep(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let regex = str_arg(vm, args, 0);
    let input = match arg(args, 1) {
        Zval::Arr(a) => a,
        _ => ArrayHandle::new(ZArray::new()),
    };
    let flags = long_arg(args, 2, 0);
    let Some(pce) = get_compiled(vm, &regex) else {
        return Zval::Bool(false);
    };
    let invert = flags & PREG_GREP_INVERT != 0;
    let mut out = ZArray::new();
    vm.ext.preg_last_error = PHP_PCRE_NO_ERROR;
    let options = if pce.utf() { 0 } else { PCRE2_NO_UTF_CHECK };
    for entry in input.entry_cursors() {
        let Some(k) = entry.key_read() else { continue };
        let Some(value) = entry.query(|_, v| v.deref()) else {
            continue;
        };
        let sv = vm.to_zstr(&value).unwrap_or_default();
        drop(value);
        let mut m = Matcher::new(vm, &pce, &sv);
        let count = m.first(0, options);
        if count >= 0 {
            if count == 0 {
                vm.notice(format!(
                    "{}(): Matched, but too many substrings",
                    vm.current_function_name()
                ));
            }
            if !invert && let Some(value) = entry.query(|_, v| v.clone()) {
                out.set(k.clone(), value);
            }
        } else if count == PCRE2_ERROR_NOMATCH {
            if invert && let Some(value) = entry.query(|_, v| v.clone()) {
                out.set(k.clone(), value);
            }
        } else {
            handle_exec_error(vm, count);
            break;
        }
    }
    Zval::arr(out)
}

fn preg_last_error(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(vm.ext.preg_last_error)
}

fn preg_last_error_msg(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::from(match vm.ext.preg_last_error {
        PHP_PCRE_NO_ERROR => "No error",
        PHP_PCRE_INTERNAL_ERROR => "Internal error",
        PHP_PCRE_BAD_UTF8_ERROR => "Malformed UTF-8 characters, possibly incorrectly encoded",
        PHP_PCRE_BAD_UTF8_OFFSET_ERROR => {
            "The offset did not correspond to the beginning of a valid UTF-8 code point"
        }
        PHP_PCRE_BACKTRACK_LIMIT_ERROR => "Backtrack limit exhausted",
        PHP_PCRE_RECURSION_LIMIT_ERROR => "Recursion limit exhausted",
        PHP_PCRE_JIT_STACKLIMIT_ERROR => "JIT stack limit exhausted",
        _ => "Unknown error",
    })
}

fn pcre_version() -> String {
    let mut buf = [0u8; 64];
    let n = unsafe { pcre2_config_8(PCRE2_CONFIG_VERSION, buf.as_mut_ptr() as *mut libc::c_void) };
    let n = (n.max(1) as usize - 1).min(buf.len());
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

pub fn register(vm: &mut Vm) {
    let ints: &[(&str, i64)] = &[
        ("PREG_PATTERN_ORDER", PREG_PATTERN_ORDER),
        ("PREG_SET_ORDER", PREG_SET_ORDER),
        ("PREG_OFFSET_CAPTURE", PREG_OFFSET_CAPTURE),
        ("PREG_UNMATCHED_AS_NULL", PREG_UNMATCHED_AS_NULL),
        ("PREG_SPLIT_NO_EMPTY", PREG_SPLIT_NO_EMPTY),
        ("PREG_SPLIT_DELIM_CAPTURE", PREG_SPLIT_DELIM_CAPTURE),
        ("PREG_SPLIT_OFFSET_CAPTURE", PREG_SPLIT_OFFSET_CAPTURE),
        ("PREG_GREP_INVERT", PREG_GREP_INVERT),
        ("PREG_NO_ERROR", PHP_PCRE_NO_ERROR),
        ("PREG_INTERNAL_ERROR", PHP_PCRE_INTERNAL_ERROR),
        ("PREG_BACKTRACK_LIMIT_ERROR", PHP_PCRE_BACKTRACK_LIMIT_ERROR),
        ("PREG_RECURSION_LIMIT_ERROR", PHP_PCRE_RECURSION_LIMIT_ERROR),
        ("PREG_BAD_UTF8_ERROR", PHP_PCRE_BAD_UTF8_ERROR),
        ("PREG_BAD_UTF8_OFFSET_ERROR", PHP_PCRE_BAD_UTF8_OFFSET_ERROR),
        ("PREG_JIT_STACKLIMIT_ERROR", PHP_PCRE_JIT_STACKLIMIT_ERROR),
    ];
    for (n, v) in ints {
        vm.define_constant(ZStr::from(*n), Zval::Long(*v), true);
    }
    let ver = pcre_version();
    let num = ver.split(' ').next().unwrap_or("");
    let mut parts = num.split('.').map(|x| x.parse::<i64>().unwrap_or(0));
    vm.define_constant(
        ZStr::from("PCRE_VERSION_MAJOR"),
        Zval::Long(parts.next().unwrap_or(0)),
        true,
    );
    vm.define_constant(
        ZStr::from("PCRE_VERSION_MINOR"),
        Zval::Long(parts.next().unwrap_or(0)),
        true,
    );
    vm.define_constant(ZStr::from("PCRE_VERSION"), Zval::from(ver), true);
    vm.define_constant(
        ZStr::from("PCRE_JIT_SUPPORT"),
        Zval::Bool(!cfg!(target_os = "wasi")),
        true,
    );
}

// ---- spl RegexIterator entry points ---------------------------------------------------------

/// `pcre2_match` with no captures: just "does it match" (options 0).
pub fn regex_is_match(vm: &mut Vm, pce: &Pce, subject: &ZStr) -> bool {
    let mut m = Matcher::new(vm, pce, subject);
    m.pcre_match(0, 0) >= 0
}

/// `php_pcre_match_impl` for RegexIterator: returns (count, matches array).
pub fn regex_matches(
    vm: &mut Vm,
    pce: &Pce,
    subject: &ZStr,
    global: bool,
    flags: i64,
) -> (i64, Zval) {
    // php_pcre_match_impl writes through a reference (`&intern->current.data`)
    let out = Zval::Ref(ZRef::new(Zval::new_arr()));
    let r = match_impl(vm, pce, subject, Some(&out), global, flags, 0);
    let n = match r {
        Zval::Long(n) => n,
        _ => 0,
    };
    (n, out)
}

/// `php_pcre_split_impl` for RegexIterator (no limit).
pub fn regex_split(vm: &mut Vm, pce: &Pce, subject: &ZStr, flags: i64) -> Zval {
    split_impl(vm, pce, subject, -1, flags)
}

/// `php_pcre_replace_impl` for RegexIterator: (replaced, count).
pub fn regex_replace(
    vm: &mut Vm,
    pce: &Pce,
    subject: &ZStr,
    replacement: &ZStr,
) -> Option<(ZStr, usize)> {
    let mut count = 0usize;
    let repl = Repl::Str(replacement.as_bytes());
    let r = replace_impl(vm, pce, subject, &repl, usize::MAX, &mut count)?;
    Some((r, count))
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("pcre", preg_match(
        php_param!(pattern: string),
        php_param!(subject: string),
        php_param!(&matches: none = php_default!(null)),
        php_param!(flags: int = php_default!(0)),
        php_param!(offset: int = php_default!(0))
    ) -> (false|int)),
    php_function!("pcre", preg_match_all(
        php_param!(pattern: string),
        php_param!(subject: string),
        php_param!(&matches: none = php_default!(null)),
        php_param!(flags: int = php_default!(0)),
        php_param!(offset: int = php_default!(0))
    ) -> (false|int)),
    php_function!("pcre", preg_replace(
        php_param!(pattern: (string|array)),
        php_param!(replacement: (string|array)),
        php_param!(subject: (string|array)),
        php_param!(limit: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(&count: none = php_default!(null))
    ) -> (null|string|array)),
    php_function!("pcre", preg_filter(
        php_param!(pattern: (string|array)),
        php_param!(replacement: (string|array)),
        php_param!(subject: (string|array)),
        php_param!(limit: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(&count: none = php_default!(null))
    ) -> (null|string|array)),
    php_function!("pcre", preg_replace_callback(
        php_param!(pattern: (string|array)),
        php_param!(callback: callable),
        php_param!(subject: (string|array)),
        php_param!(limit: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(&count: none = php_default!(null)),
        php_param!(flags: int = php_default!(0))
    ) -> (null|string|array)),
    php_function!("pcre", preg_replace_callback_array(
        php_param!(pattern: array),
        php_param!(subject: (string|array)),
        php_param!(limit: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(&count: none = php_default!(null)),
        php_param!(flags: int = php_default!(0))
    ) -> (null|string|array)),
    php_function!("pcre", preg_split(
        php_param!(pattern: string),
        php_param!(subject: string),
        php_param!(limit: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(flags: int = php_default!(0))
    ) -> (false|array)),
    php_function!("pcre", preg_quote(
        php_param!(str: string),
        php_param!(delimiter: (null|string) = php_default!(null))
    ) -> string),
    php_function!("pcre", preg_grep(
        php_param!(pattern: string),
        php_param!(array: array),
        php_param!(flags: int = php_default!(0))
    ) -> (false|array)),
    php_function!("pcre", preg_last_error() -> int),
    php_function!("pcre", preg_last_error_msg() -> string),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_prefix_sizes_and_literal_joins_cover_boundaries() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let regex = ZStr::from("~x~");
        let pattern = get_compiled(&mut vm, &regex).unwrap();
        let mut matcher = Matcher::new(&vm, &pattern, &[]);
        assert_eq!(matcher.first(0, 0), PCRE2_ERROR_NOMATCH);
        for (len, prefix) in [
            (8, 0),
            (9, 8),
            (16, 8),
            (17, 16),
            (24, 16),
            (25, 17),
            (128, 120),
        ] {
            let mut bytes = vec![0; len];
            bytes[len / 2] = b'x';
            let subject = ZStr::from_slice(&bytes);
            assert_eq!(subject_prefix(&subject).len(), prefix);
            for replacement in ["two", ""] {
                let (result, count) =
                    cached_literal_replace(&vm, &regex, &ZStr::from(replacement), &subject)
                        .unwrap();
                assert_eq!(count, 1);
                let mut expected = bytes.clone();
                expected.splice(len / 2..=len / 2, replacement.bytes());
                assert_eq!(result.as_bytes(), expected);
            }
        }
    }

    #[test]
    fn equal_match_keys_still_check_the_subject_prefix() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let pattern = get_compiled(&mut vm, b"~^x~").unwrap();
        for len in [16, 24] {
            let original = &[0u8; 24][..len];
            let mut collision = original.to_vec();
            // Cancel the last word with the first (16) or middle (24).
            let change = if len == 16 {
                1u64.rotate_left(29)
            } else {
                1u64.rotate_right(43 - 29)
            };
            collision[len - 16..len - 8].copy_from_slice(&change.to_le_bytes());
            collision[len - 8] = 1;
            with_g(|g| {
                let state = &mut g.matches;
                let (slot, _) = state.probe_match(&pattern, original, PCRE2_NO_UTF_CHECK, 0);
                let slot = slot.unwrap();
                state.store_match(slot, &pattern, original, ShortResult::Miss);
                let (other, hit) = state.probe_match(&pattern, &collision, PCRE2_NO_UTF_CHECK, 0);
                assert_eq!(slot.key, other.unwrap().key);
                assert!(hit.is_none());
            });
        }
    }

    #[test]
    fn longer_match_keys_require_every_byte_before_the_final_word() {
        for len in 25..=CACHED_SUBJECT {
            let original = &[0; CACHED_SUBJECT][..len];
            for i in 0..len - 8 {
                let mut collision = original.to_vec();
                collision[i] = 1;
                // Cancel the changed prefix loads with the final rotation.
                let change = subject_word(&collision).rotate_right(29);
                collision[len - 8..].copy_from_slice(&change.to_le_bytes());
                assert_eq!(subject_word(original), subject_word(&collision));
                assert!(!same_subject(original, &collision));
            }
        }
    }

    #[test]
    fn cached_captures_preserve_holes_names_and_offsets() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        for (pattern, named) in [("~(a)?(bc)(d)?~", false), ("~(a)?(?<word>bc)(d)?~", true)] {
            let regex = ZStr::from(pattern);
            let _compiled = get_compiled(&mut vm, &regex).unwrap();
            for _ in 0..2 {
                let (rc, row) = fast_preg_match_matches(&vm, &regex, b"abc", 0, 1).unwrap();
                assert!(matches!(rc, Zval::Long(1)));
                assert_eq!(row.len(), if named { 4 } else { 3 });
                for (index, expected) in [(0, "bc"), (1, ""), (2, "bc")] {
                    let value = row.get_int(index).unwrap();
                    assert_eq!(value.as_zstr().unwrap().as_bytes(), expected.as_bytes());
                }
                if named {
                    assert_eq!(
                        row.get_str(b"word").unwrap().as_zstr().unwrap().as_bytes(),
                        b"bc"
                    );
                }
            }
            let flags = PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL;
            let (_, row) = fast_preg_match_matches(&vm, &regex, b"abc", flags, 1).unwrap();
            for (index, offset) in [(0, 1), (1, -1), (2, 1), (3, -1)] {
                let pair = row.get_int(index).unwrap();
                let pair = pair.as_arr().unwrap();
                assert!(matches!(*pair.get_int(1).unwrap(), Zval::Long(n) if n == offset));
                assert_eq!(pair.get_int(0).unwrap().is_null(), offset < 0);
            }
            assert!(matches!(
                fast_preg_match_2(&vm, &regex, b"abc"),
                Some(Zval::Long(1))
            ));
            assert!(matches!(
                fast_preg_match_2(&vm, &regex, b"x"),
                Some(Zval::Long(0))
            ));
        }
    }

    #[test]
    fn mixed_capture_hits_keep_duplicate_names_and_numeric_order() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let regex = ZStr::from("~(?J)^(?:(?<part>a)|(?<part>b))?(c)?$~");
        get_compiled(&mut vm, &regex).unwrap();
        for _ in 0..2 {
            for text in ["a", "b"] {
                let (_, row) = fast_preg_match_matches(
                    &vm,
                    &regex,
                    text.as_bytes(),
                    PREG_UNMATCHED_AS_NULL,
                    0,
                )
                .unwrap();
                assert_eq!(row.len(), 5);
                assert_eq!(row.find_str_pos(b"part"), Some(1));
                assert_eq!(
                    row.get_str(b"part").unwrap().as_zstr().unwrap().as_bytes(),
                    text.as_bytes()
                );
                assert!(row.get_int(3).unwrap().is_null());
                assert_eq!(row.next_index(), 4);
            }
            let (_, row) = fast_preg_match_matches(&vm, &regex, b"", 0, 0).unwrap();
            assert_eq!(row.len(), 1);
            assert!(row.get_int(0).unwrap().as_zstr().unwrap().is_empty());
        }
    }

    #[test]
    fn utf_predicate_checks_every_byte_of_overlapping_words() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let regex = ZStr::from("~^.+$~u");
        get_compiled(&mut vm, &regex).unwrap();
        for len in 3..=33 {
            let mut bytes = vec![b'a'; len];
            assert!(matches!(
                fast_preg_match_2(&vm, &regex, &bytes),
                Some(Zval::Long(1))
            ));
            for i in 0..len {
                bytes[i] = 0xff;
                assert!(fast_preg_match_2(&vm, &regex, &bytes).is_none());
                bytes[i] = b'a';
            }
            bytes[..2].copy_from_slice("é".as_bytes());
            assert!(matches!(
                fast_preg_match_2(&vm, &regex, &bytes),
                Some(Zval::Long(1))
            ));
        }
    }

    #[test]
    fn cached_callback_spans_keep_gaps_and_limit() {
        use crate::func::FastBuiltin;
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let regex = ZStr::from("~[^,]+~");
        let _compiled = get_compiled(&mut vm, &regex).unwrap();
        let subject = ZStr::from("a b,,c/d");
        for (action, limit, expected, count) in [
            (FastBuiltin::Rawurlencode, -1, "a%20b,,c%2Fd", 2),
            (FastBuiltin::Urlencode, 1, "a+b,,c/d", 1),
            (FastBuiltin::Strtoupper, -1, "A B,,C/D", 2),
        ] {
            let (value, hits) =
                cached_callback_replace(&vm, &regex, &subject, action, limit).unwrap();
            assert_eq!(hits, count);
            assert_eq!(value.as_zstr().unwrap().as_bytes(), expected.as_bytes());
        }
    }

    #[test]
    fn repeated_replacements_keep_original_bytes_and_live_limits() {
        use crate::func::FastBuiltin;
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let regex = ZStr::from("~[a-zA-Z]+~");
        get_compiled(&mut vm, &regex).unwrap();
        let subject = ZStr::from_slice(b"Ab\0cD\xffEF");
        for _ in 0..2 {
            for (rep, expected) in [
                ("xy", b"xy\0xy\xffxy".as_slice()),
                ("", b"\0\xff"),
                ("z", b"z\0z\xffz"),
                ("123", b"123\x00123\xff123"),
            ] {
                let (out, count) =
                    cached_literal_replace(&vm, &regex, &ZStr::from(rep), &subject).unwrap();
                assert_eq!(out.as_bytes(), expected);
                assert_eq!(count, 3);
            }
            for rep in ["$", "\\", "$0"] {
                assert!(cached_literal_replace(&vm, &regex, &ZStr::from(rep), &subject).is_none());
            }
            for (action, limit, expected, count) in [
                (FastBuiltin::Strtoupper, 1, b"AB\0cD\xffEF", 1),
                (FastBuiltin::Strtolower, -1, b"ab\0cd\xffef", 3),
                (FastBuiltin::Strtolower, 0, b"Ab\0cD\xffEF", 0),
            ] {
                let (out, hits) =
                    cached_callback_replace(&vm, &regex, &subject, action, limit).unwrap();
                assert_eq!(hits, count);
                assert_eq!(out.as_zstr().unwrap().as_bytes(), expected);
                assert_eq!(ZStr::ptr_eq(out.as_zstr().unwrap(), &subject), hits == 0);
            }
            assert_eq!(subject.as_bytes(), b"Ab\0cD\xffEF");
        }
        let subject = ZStr::from("a,bbb");
        let (out, hits) = cached_literal_replace(&vm, &regex, &ZStr::from("xy"), &subject).unwrap();
        assert_eq!(hits, 2);
        assert_eq!(out.as_bytes(), b"xy,xy");
    }

    #[test]
    fn packed_offsets_keep_utf_boundaries_and_error_fallback() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let regex = ZStr::from("~(x)?(é)~u");
        get_compiled(&mut vm, &regex).unwrap();
        let subject = "aé".as_bytes();
        for jit in ["0", "1"] {
            vm.ini.insert(ZStr::from_slice(JIT), ZStr::from(jit));
            for flags in [
                PREG_OFFSET_CAPTURE,
                PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL,
            ] {
                let (_, row) = fast_preg_match_matches(&vm, &regex, subject, flags, 1).unwrap();
                assert_eq!(row.len(), 3);
                for (i, offset) in [(0, 1), (1, -1), (2, 1)] {
                    let item = row.get_int(i).unwrap();
                    let pair = item.as_arr().unwrap();
                    assert!(matches!(*pair.get_int(1).unwrap(), Zval::Long(n) if n == offset));
                    let text = pair.get_int(0).unwrap();
                    if i != 1 {
                        assert_eq!(text.as_zstr().unwrap().as_bytes(), &subject[1..]);
                    } else if flags & PREG_UNMATCHED_AS_NULL != 0 {
                        assert!(text.is_null());
                    } else {
                        assert!(text.as_zstr().unwrap().is_empty());
                    }
                }
            }
            assert!(fast_preg_match_matches(&vm, &regex, subject, 0, 2).is_none());
        }
        vm.ext.preg_last_error = PHP_PCRE_BAD_UTF8_ERROR;
        assert!(fast_preg_match_matches(&vm, &regex, subject, 0, 1).is_none());
        assert!(fast_preg_match_2(&vm, &regex, subject).is_none());
        assert_eq!(vm.ext.preg_last_error, PHP_PCRE_BAD_UTF8_ERROR);
    }

    #[test]
    fn cached_predicates_keep_pattern_identity_and_live_limits() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let yes = ZStr::from("~(*NO_JIT)^a+$~");
        let no = ZStr::from("~(*NO_JIT)^b+$~");
        get_compiled(&mut vm, &yes).unwrap();
        get_compiled(&mut vm, &no).unwrap();
        for len in [1, 8, 9, 16, 17, 24, 25, 128] {
            let text = &[b'a'; 128][..len];
            for _ in 0..2 {
                assert!(matches!(
                    fast_preg_match_2(&vm, &yes, text),
                    Some(Zval::Long(1))
                ));
                assert!(matches!(
                    fast_preg_match_2(&vm, &no, text),
                    Some(Zval::Long(0))
                ));
            }
            vm.ini
                .insert(ZStr::from_slice(BACKTRACK_LIMIT), ZStr::from("0"));
            assert!(fast_preg_match_2(&vm, &yes, text).is_none());
            vm.ini.remove(BACKTRACK_LIMIT);
            assert!(matches!(
                fast_preg_match_2(&vm, &yes, text),
                Some(Zval::Long(1))
            ));
        }
    }

    #[test]
    fn match_context_follows_the_active_ini_map_across_requests() {
        for limited in [true, false] {
            let _request = crate::RequestGuard::begin();
            let mut vm = Vm::new();
            let pattern = get_compiled(&mut vm, b"~(*NO_JIT)^a+$~").unwrap();
            let search = |vm: &Vm| Matcher::new(vm, &pattern, b"aaa").first(0, PCRE2_NO_UTF_CHECK);
            if limited {
                vm.ini
                    .insert(ZStr::from_slice(BACKTRACK_LIMIT), ZStr::from_slice(b"0"));
                assert_eq!(search(&vm), PCRE2_ERROR_MATCHLIMIT);
                let saved = vm.ini.clone();
                vm.ini.clear();
                assert_eq!(search(&vm), 1);
                vm.ini = saved;
                assert_eq!(search(&vm), PCRE2_ERROR_MATCHLIMIT);
            } else {
                assert_eq!(search(&vm), 1);
            }
        }
    }
}
