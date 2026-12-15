//! Request-independent syntax trees for long-lived hosts.
//!
//! Keys are exact source bytes and lexer mode, not file timestamps. Callers
//! still open/read the script on every request (including stream wrappers and
//! permission checks). No constants, class IDs, functions or runtime values
//! enter this cache: binding and compilation run against the current VM.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use php_ast::Program;
use php_parser::ParseError;

struct Entry {
    program: Arc<Program>,
    used: u64,
    bytes: usize,
}

struct SourceCache {
    modes: [HashMap<Vec<u8>, Entry>; 2],
    bytes: usize,
    clock: u64,
    max_bytes: usize,
    max_entries: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
    bypasses: u64,
    parse_errors: u64,
    clears: u64,
    parse_ns: u64,
}

fn retained_bytes(program: &Program) -> usize {
    // Charge the immutable root and its shared-owner bookkeeping in the
    // same units as the tree. The cache entry and key are charged separately.
    let shared_root = std::mem::size_of::<Program>() + 2 * std::mem::size_of::<usize>() + 16;
    shared_root.saturating_add(php_ast::retained_program_bytes(program))
}

impl SourceCache {
    fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            modes: Default::default(),
            bytes: 0,
            clock: 0,
            max_bytes,
            max_entries,
            hits: 0,
            misses: 0,
            evictions: 0,
            bypasses: 0,
            parse_errors: 0,
            clears: 0,
            parse_ns: 0,
        }
    }

    fn parse(&mut self, src: &[u8], short_tags: bool) -> Result<Arc<Program>, ParseError> {
        self.clock = self.clock.saturating_add(1);
        let mode = usize::from(short_tags);
        if let Some(entry) = self.modes[mode].get_mut(src) {
            entry.used = self.clock;
            self.hits = self.hits.saturating_add(1);
            return Ok(entry.program.clone());
        }
        self.misses = self.misses.saturating_add(1);
        let started = Instant::now();
        let parsed = php_parser::parse_with(src, short_tags);
        let elapsed_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        self.parse_ns = self.parse_ns.saturating_add(elapsed_ns);
        let program = match parsed {
            Ok(p) => Arc::new(p),
            Err(e) => {
                self.parse_errors = self.parse_errors.saturating_add(1);
                return Err(e);
            }
        };
        let bytes = retained_bytes(&program)
            .saturating_add(src.len())
            .saturating_add(std::mem::size_of::<Entry>() + std::mem::size_of::<Vec<u8>>());
        // Bound retained AST allocations as well as source bytes. Oversize
        // scripts execute normally without evicting the working set; the
        // entry cap separately bounds hash-table bookkeeping.
        if bytes > self.max_bytes || self.max_entries == 0 {
            self.bypasses = self.bypasses.saturating_add(1);
            return Ok(program);
        }
        while self.bytes > self.max_bytes - bytes
            || self.modes.iter().map(HashMap::len).sum::<usize>() >= self.max_entries
        {
            let (mode, source) = self
                .modes
                .iter()
                .enumerate()
                .flat_map(|(m, map)| map.iter().map(move |(s, e)| (m, s, e.used)))
                .min_by_key(|(_, _, used)| *used)
                .map(|(m, s, _)| (m, s.clone()))
                .unwrap();
            self.bytes -= self.modes[mode].remove(&source).unwrap().bytes;
            self.evictions = self.evictions.saturating_add(1);
        }
        self.bytes += bytes;
        self.modes[mode].insert(
            src.to_vec(),
            Entry {
                program: program.clone(),
                used: self.clock,
                bytes,
            },
        );
        Ok(program)
    }
}

// The AST is immutable and Send + Sync. One process-wide budget is shared
// by all FPM workers rather than multiplying retained syntax by pool size.
// The mutex also prevents duplicate cold parses of the same source. No user
// code runs while it is held, and hits only hash bytes and clone an Arc.
static CACHE: LazyLock<Mutex<SourceCache>> =
    LazyLock::new(|| Mutex::new(SourceCache::new(128 * 1024 * 1024, 2048)));

pub(crate) fn parse(src: &[u8], short_tags: bool) -> Result<Arc<Program>, ParseError> {
    let _arena = crate::mem::pause();
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .parse(src, short_tags)
}

pub(crate) fn evict(src: &[u8], short_tags: bool) {
    let _arena = crate::mem::pause();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let mode = usize::from(short_tags);
    if let Some(removed) = cache.modes[mode].remove(src) {
        cache.bytes = cache.bytes.saturating_sub(removed.bytes);
    }
}

/// Drop all cached syntax trees (used on hot reload so newly deployed scripts
/// start from a clean slate).
pub(crate) fn clear() {
    let _arena = crate::mem::pause();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.modes[0].clear();
    cache.modes[1].clear();
    cache.bytes = 0;
    cache.clears = cache.clears.saturating_add(1);
}

pub(crate) fn stats() -> crate::metrics::CacheMetrics {
    let _arena = crate::mem::pause();
    let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let entries = cache.modes.iter().map(HashMap::len).sum::<usize>() as u64;
    crate::metrics::CacheMetrics {
        entries,
        bytes: cache.bytes as u64,
        max_bytes: cache.max_bytes as u64,
        max_entries: cache.max_entries as u64,
        hits_total: cache.hits,
        misses_total: cache.misses,
        evictions_total: cache.evictions,
        bypasses_total: cache.bypasses,
        clears_total: cache.clears,
        invalidations_total: 0,
        errors_total: cache.parse_errors,
        duration_seconds_total: cache.parse_ns as f64 / 1_000_000_000.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_and_lexer_mode_are_both_keys() {
        let mut cache = SourceCache::new(1024 * 1024, 8);
        let first = cache.parse(b"<? echo 1;", true).unwrap();
        assert!(Arc::ptr_eq(
            &first,
            &cache.parse(b"<? echo 1;", true).unwrap()
        ));
        let changed = cache.parse(b"<? echo 2;", true).unwrap();
        assert!(!Arc::ptr_eq(&first, &changed));
        let mode = cache.parse(b"<? echo 1;", false).unwrap();
        assert!(matches!(mode[0].kind, php_ast::StmtKind::InlineHtml(_)));
        assert!(!Arc::ptr_eq(&first, &mode));
    }

    #[test]
    fn eviction_keeps_live_handles_valid_and_errors_are_not_cached() {
        let mut cache = SourceCache::new(1024 * 1024, 2);
        let a = cache.parse(b"<?php echo 1;", true).unwrap();
        let b = cache.parse(b"<?php echo 2;", true).unwrap();
        assert!(Arc::ptr_eq(
            &a,
            &cache.parse(b"<?php echo 1;", true).unwrap()
        ));
        cache.parse(b"<?php echo 3;", true).unwrap();
        assert_eq!(b.len(), 1);
        assert!(!Arc::ptr_eq(
            &b,
            &cache.parse(b"<?php echo 2;", true).unwrap()
        ));
        assert!(cache.parse(b"<?php echo ;", true).is_err());
        assert!(cache.bytes <= 1024 * 1024);
        assert_eq!(cache.modes.iter().map(HashMap::len).sum::<usize>(), 2);
    }
    #[test]
    fn allocation_budget_rejects_oversize_trees_without_flushing_cache() {
        let mut cache = SourceCache::new(1024 * 1024, 8);
        let small = cache.parse(b"<?php echo 1;", true).unwrap();
        let small_bytes = cache.bytes;
        cache.max_bytes = small_bytes * 2;
        let source = format!("<?php $a = [{}];", "1,".repeat(1000));
        let large = cache.parse(source.as_bytes(), true).unwrap();
        assert_eq!(large.len(), 1);
        assert_eq!(cache.bytes, small_bytes);
        assert!(Arc::ptr_eq(
            &small,
            &cache.parse(b"<?php echo 1;", true).unwrap()
        ));
    }

    #[test]
    fn retained_tree_charge_matches_the_allocation_observer() {
        let fixtures: &[&[u8]] = &[
            b"",
            include_bytes!("../../../tests/cases/php_src_lang/fiber_resume_state.php"),
            include_bytes!("../../../tests/cases/xmlreader/fiber_stream_callbacks.php"),
            br#"<?php
                namespace Demo;
                use Library\{One, Two as Alias};
                /** Class documentation. */
                #[One([1, 'two'])]
                class Example implements One, Alias {
                    use Left, Right {
                        Left::run insteadof Right;
                        Right::run as private other;
                    }
                    public string $value {
                        get => "value";
                    }
                    public function method((One&Alias)|null $input = null): string {
                        try {
                            $arrow = fn($key) => match ($key) {
                                1, 2 => "a {$key}",
                                default => "other",
                            };
                            return $arrow(1);
                        } catch (\Exception|\Error $e) {
                            return $e->getMessage();
                        } finally {
                            echo "done";
                        }
                    }
                }
            "#,
        ];
        for src in fixtures {
            // Initialize any parser globals outside the measured interval.
            let _ = php_parser::parse_with(src, false).unwrap();
            let (program, observed) = crate::mem::measure_untracked(|| {
                Arc::new(php_parser::parse_with(src, false).unwrap())
            });
            assert_eq!(retained_bytes(&program), observed);
        }
    }

    #[test]
    fn immutable_syntax_is_shared_across_worker_threads() {
        let a = std::thread::spawn(|| parse(b"<?php echo 'shared AST';", true).unwrap());
        let b = std::thread::spawn(|| parse(b"<?php echo 'shared AST';", true).unwrap());
        assert!(Arc::ptr_eq(&a.join().unwrap(), &b.join().unwrap()));
    }
}
