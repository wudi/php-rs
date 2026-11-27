//! Request-independent syntax trees for long-lived hosts.
//!
//! Keys are exact source bytes and lexer mode, not file timestamps. Callers
//! still open/read the script on every request (including stream wrappers and
//! permission checks). No constants, class IDs, functions or runtime values
//! enter this cache: binding and compilation run against the current VM.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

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
}

impl SourceCache {
    fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            modes: Default::default(),
            bytes: 0,
            clock: 0,
            max_bytes,
            max_entries,
        }
    }

    fn parse(&mut self, src: &[u8], short_tags: bool) -> Result<Arc<Program>, ParseError> {
        self.clock = self.clock.saturating_add(1);
        let mode = usize::from(short_tags);
        if let Some(entry) = self.modes[mode].get_mut(src) {
            entry.used = self.clock;
            return Ok(entry.program.clone());
        }
        let (parsed, retained) =
            crate::mem::measure_untracked(|| php_parser::parse_with(src, short_tags).map(Arc::new));
        let program = parsed?;
        let bytes =
            retained + src.len() + std::mem::size_of::<Entry>() + std::mem::size_of::<Vec<u8>>();
        // Bound retained AST allocations as well as source bytes. Oversize
        // scripts execute normally without evicting the working set; the
        // entry cap separately bounds hash-table bookkeeping.
        if bytes > self.max_bytes || self.max_entries == 0 {
            return Ok(program);
        }
        while self.bytes + bytes > self.max_bytes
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

/// Drop all cached syntax trees (used on hot reload so newly deployed scripts
/// start from a clean slate).
pub(crate) fn clear() {
    let _arena = crate::mem::pause();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.modes[0].clear();
    cache.modes[1].clear();
    cache.bytes = 0;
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
    fn immutable_syntax_is_shared_across_worker_threads() {
        let a = std::thread::spawn(|| parse(b"<?php echo 'shared AST';", true).unwrap());
        let b = std::thread::spawn(|| parse(b"<?php echo 'shared AST';", true).unwrap());
        assert!(Arc::ptr_eq(&a.join().unwrap(), &b.join().unwrap()));
    }
}
