use std::cell::RefCell;
use std::env;
use std::io::IsTerminal;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};

const MAX_ACTIVE_DOWNLOAD_BARS: usize = 4;
const DRAW_HZ: u8 = 20;
const TICK_INTERVAL: Duration = Duration::from_millis(80);
const SPINNER_TICKS: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏", "✓"];
const BAR_CHARS: &str = "━━╸─";

thread_local! {
    static CURRENT_SETTINGS: RefCell<Settings> = const { RefCell::new(Settings::new()) };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Settings {
    pub(super) no_progress: bool,
    pub(super) no_ansi: bool,
    pub(super) quiet: bool,
    pub(super) verbose: bool,
}

impl Settings {
    pub(super) const fn new() -> Self {
        Self {
            no_progress: false,
            no_ansi: false,
            quiet: false,
            verbose: false,
        }
    }

    pub(super) fn should_render(&self) -> bool {
        if self.no_progress || self.no_ansi || self.quiet {
            return false;
        }
        if env_flag_enabled("COMPOSER_NO_PROGRESS") {
            return false;
        }
        if env::var("TERM")
            .ok()
            .is_some_and(|term| term.eq_ignore_ascii_case("dumb"))
        {
            return false;
        }
        if let Ok(override_val) = env::var("PHP_RS_COMPOSER_PROGRESS") {
            match override_val.trim().to_ascii_lowercase().as_str() {
                "0" | "false" | "never" | "off" => return false,
                "1" | "true" | "always" | "on" => return true,
                _ => {}
            }
        }
        std::io::stderr().is_terminal()
    }

    pub(super) fn use_color(&self) -> bool {
        !self.no_ansi && env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
    }
}

fn env_flag_enabled(name: &str) -> bool {
    env::var_os(name).is_some_and(|value| value != "" && value != "0")
}

pub(super) struct ScopeGuard {
    previous: Settings,
}

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        CURRENT_SETTINGS.with(|cell| {
            *cell.borrow_mut() = self.previous;
        });
    }
}

pub(super) fn enter(settings: Settings) -> ScopeGuard {
    let previous = CURRENT_SETTINGS.with(|cell| {
        let prev = *cell.borrow();
        *cell.borrow_mut() = settings;
        prev
    });
    ScopeGuard { previous }
}

pub(super) fn current() -> Settings {
    CURRENT_SETTINGS.with(|cell| *cell.borrow())
}

pub(super) fn is_active() -> bool {
    current().should_render()
}

fn draw_target(active: bool) -> ProgressDrawTarget {
    if active {
        ProgressDrawTarget::stderr_with_hz(DRAW_HZ)
    } else {
        ProgressDrawTarget::hidden()
    }
}

fn spinner_style(color: bool) -> ProgressStyle {
    let template = if color {
        "  {spinner:.cyan.bold} {msg} \x1b[2m({elapsed})\x1b[0m"
    } else {
        "  {spinner} {msg} ({elapsed})"
    };
    ProgressStyle::with_template(template)
        .expect("valid spinner template")
        .tick_strings(SPINNER_TICKS)
}

fn finished_line(color: bool, message: &str, elapsed: Duration) -> String {
    let dur = format_duration(elapsed);
    if color {
        format!("  \x1b[32;1m✓\x1b[0m {message} \x1b[2m({dur})\x1b[0m")
    } else {
        format!("  ✓ {message} ({dur})")
    }
}

/// Indeterminate spinner for single-phase Composer work (dependency solving, autoload dumping).
pub(super) struct Spinner {
    bar: ProgressBar,
    active: bool,
    color: bool,
    started: Instant,
    finished: bool,
}

impl Spinner {
    pub(super) fn start(message: impl Into<String>) -> Self {
        let settings = current();
        let active = settings.should_render();
        let color = settings.use_color();
        Self::with_target(message, active, color, draw_target(active))
    }

    fn with_target(
        message: impl Into<String>,
        active: bool,
        color: bool,
        target: ProgressDrawTarget,
    ) -> Self {
        let bar = ProgressBar::with_draw_target(None, target);
        if active {
            bar.set_style(spinner_style(color));
            bar.set_message(message.into());
            bar.enable_steady_tick(TICK_INTERVAL);
        }
        Self {
            bar,
            active,
            color,
            started: Instant::now(),
            finished: false,
        }
    }

    pub(super) fn finish_with(mut self, message: impl AsRef<str>) {
        self.finished = true;
        if self.active {
            let line = finished_line(self.color, message.as_ref(), self.started.elapsed());
            self.bar.finish_and_clear();
            eprintln!("{line}");
        }
    }

    pub(super) fn clear(mut self) {
        self.finished = true;
        if self.active {
            self.bar.finish_and_clear();
        }
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        if self.active && !self.finished {
            self.bar.finish_and_clear();
        }
    }
}

/// Live progress tracker for parallel Composer repository metadata fetches.
pub(super) struct MetadataProgress {
    bar: ProgressBar,
    active: bool,
    color: bool,
    started: Instant,
    fetched: AtomicUsize,
    finished: AtomicBool,
}

impl MetadataProgress {
    pub(super) fn start() -> Self {
        let settings = current();
        let active = settings.should_render();
        let color = settings.use_color();
        Self::with_target(active, color, draw_target(active))
    }

    fn with_target(active: bool, color: bool, target: ProgressDrawTarget) -> Self {
        let bar = ProgressBar::with_draw_target(None, target);
        if active {
            let template = if color {
                "  {spinner:.cyan.bold} {prefix:.bold} {pos} {msg:.dim}\x1b[2m({elapsed})\x1b[0m"
            } else {
                "  {spinner} {prefix} {pos} {msg}({elapsed})"
            };
            bar.set_style(
                ProgressStyle::with_template(template)
                    .expect("valid metadata template")
                    .tick_strings(SPINNER_TICKS),
            );
            bar.set_prefix("Fetching metadata");
            bar.enable_steady_tick(TICK_INTERVAL);
        }
        Self {
            bar,
            active,
            color,
            started: Instant::now(),
            fetched: AtomicUsize::new(0),
            finished: AtomicBool::new(false),
        }
    }

    pub(super) fn record_package(&self, name: &str) {
        let count = self.fetched.fetch_add(1, Relaxed) + 1;
        if self.active {
            self.bar.set_position(count as u64);
            self.bar
                .set_message(format!("· {} ", truncate_label(name, 32)));
        }
    }

    pub(super) fn finish(self) {
        self.finished.store(true, Relaxed);
        if !self.active {
            return;
        }
        let count = self.fetched.load(Relaxed);
        self.bar.finish_and_clear();
        if count > 0 {
            let noun = if count == 1 { "package" } else { "packages" };
            let line = finished_line(
                self.color,
                &format!("Resolved metadata for {count} {noun}"),
                self.started.elapsed(),
            );
            eprintln!("{line}");
        }
    }
}

impl Drop for MetadataProgress {
    fn drop(&mut self) {
        if self.active && !self.finished.load(Relaxed) {
            self.bar.finish_and_clear();
        }
    }
}

/// Multi-progress bar coordinator for parallel package download, cache restore, and extraction.
pub(super) struct PackageProgress {
    multi: MultiProgress,
    main: ProgressBar,
    active: bool,
    color: bool,
    verbose: bool,
    action_past: &'static str,
    total: usize,
    single_label: Option<String>,
    started: Instant,
    bytes_downloaded: AtomicU64,
    last_summary_ms: AtomicU64,
    cached_count: AtomicUsize,
    downloaded_count: AtomicUsize,
    git_count: AtomicUsize,
    active_slots: AtomicUsize,
    finished: AtomicBool,
}

impl PackageProgress {
    pub(super) fn start(
        action: &'static str,
        action_past: &'static str,
        total: usize,
        single_label: Option<String>,
    ) -> Self {
        let settings = current();
        let active = settings.should_render() && total > 0;
        let color = settings.use_color();
        Self::with_target(
            action,
            action_past,
            total,
            single_label,
            active,
            color,
            settings.verbose,
            draw_target(active),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_target(
        action: &'static str,
        action_past: &'static str,
        total: usize,
        single_label: Option<String>,
        active: bool,
        color: bool,
        verbose: bool,
        target: ProgressDrawTarget,
    ) -> Self {
        let multi = MultiProgress::with_draw_target(target);
        let main = multi.add(ProgressBar::new(total as u64));
        if active {
            let template = if total == 1 {
                if color {
                    "  {spinner:.cyan.bold} {prefix:.bold} [{bar:20.cyan/dark_gray}] {pos}/{len} {msg:.dim}\x1b[2m({elapsed})\x1b[0m"
                } else {
                    "  {spinner} {prefix} [{bar:20}] {pos}/{len} {msg}({elapsed})"
                }
            } else if color {
                "  {spinner:.cyan.bold} {prefix:.bold} [{bar:20.cyan/dark_gray}] {pos:>3}/{len:<3} {msg:.dim}\x1b[2m({elapsed})\x1b[0m"
            } else {
                "  {spinner} {prefix} [{bar:20}] {pos:>3}/{len:<3} {msg}({elapsed})"
            };
            main.set_style(
                ProgressStyle::with_template(template)
                    .expect("valid package progress template")
                    .progress_chars(BAR_CHARS)
                    .tick_strings(SPINNER_TICKS),
            );
            main.set_prefix(action);
            if let Some(single) = &single_label {
                main.set_message(format!("{} ", truncate_label(single, 28)));
            }
            main.enable_steady_tick(TICK_INTERVAL);
        }
        Self {
            multi,
            main,
            active,
            color,
            verbose,
            action_past,
            total,
            single_label,
            started: Instant::now(),
            bytes_downloaded: AtomicU64::new(0),
            last_summary_ms: AtomicU64::new(0),
            cached_count: AtomicUsize::new(0),
            downloaded_count: AtomicUsize::new(0),
            git_count: AtomicUsize::new(0),
            active_slots: AtomicUsize::new(0),
            finished: AtomicBool::new(false),
        }
    }

    #[cfg(test)]
    pub(super) fn is_active(&self) -> bool {
        self.active
    }

    /// Whether per-package status lines (`  - Installing ...`) should be printed to stderr.
    pub(super) fn show_item_lines(&self) -> bool {
        !self.active || self.verbose
    }

    /// Print a status or warning line cleanly above any active progress bars.
    pub(super) fn println(&self, line: impl AsRef<str>) {
        if self.active {
            let _ = self.multi.println(line.as_ref());
        } else {
            eprintln!("{}", line.as_ref());
        }
    }

    /// Suspend progress rendering while an external hook (e.g. PHP script/plugin) may write output.
    pub(super) fn suspend<R>(&self, f: impl FnOnce() -> R) -> R {
        if self.active {
            self.multi.suspend(f)
        } else {
            f()
        }
    }

    /// Begin tracking a network download or VCS checkout with an optional child progress bar.
    pub(super) fn begin_transfer(&self, name: &str, version: &str) -> ActiveTransfer<'_> {
        let label = format!("{name} ({version})");
        let bar = if self.active && self.claim_slot() {
            let pb = self
                .multi
                .insert_after(&self.main, ProgressBar::new_spinner());
            let template = if self.color {
                "    \x1b[36m↓\x1b[0m {prefix:<22.dim} {bytes:>9} ({bytes_per_sec})"
            } else {
                "    ↓ {prefix:<22} {bytes:>9} ({bytes_per_sec})"
            };
            pb.set_style(
                ProgressStyle::with_template(template)
                    .expect("valid indeterminate download template")
                    .tick_strings(SPINNER_TICKS),
            );
            pb.set_prefix(truncate_label(&label, 22));
            pb.enable_steady_tick(TICK_INTERVAL);
            Some(pb)
        } else {
            None
        };
        ActiveTransfer {
            parent: self,
            bar,
            has_total: false,
            last_bytes: 0,
        }
    }

    fn claim_slot(&self) -> bool {
        self.active_slots
            .fetch_update(Relaxed, Relaxed, |current| {
                (current < MAX_ACTIVE_DOWNLOAD_BARS).then_some(current + 1)
            })
            .is_ok()
    }

    fn add_bytes(&self, delta: u64) {
        if delta == 0 {
            return;
        }
        self.bytes_downloaded.fetch_add(delta, Relaxed);
        if self.active {
            let now_ms = self.started.elapsed().as_millis() as u64;
            let prev = self.last_summary_ms.load(Relaxed);
            if now_ms.saturating_sub(prev) >= 80
                && self
                    .last_summary_ms
                    .compare_exchange(prev, now_ms, Relaxed, Relaxed)
                    .is_ok()
            {
                self.refresh_summary(None);
            }
        }
    }

    pub(super) fn complete_cached(&self, name: &str) {
        self.cached_count.fetch_add(1, Relaxed);
        self.advance(name);
    }

    pub(super) fn complete_downloaded(&self, name: &str) {
        self.downloaded_count.fetch_add(1, Relaxed);
        self.advance(name);
    }

    pub(super) fn complete_git(&self, name: &str) {
        self.git_count.fetch_add(1, Relaxed);
        self.advance(name);
    }

    fn advance(&self, name: &str) {
        if !self.active {
            return;
        }
        self.main.inc(1);
        self.refresh_summary(Some(name));
    }

    fn refresh_summary(&self, current_pkg: Option<&str>) {
        let bytes = self.bytes_downloaded.load(Relaxed);
        let cached = self.cached_count.load(Relaxed);
        let mut parts = Vec::new();
        if bytes > 0 {
            let elapsed_secs = self.started.elapsed().as_secs_f64().max(0.05);
            let rate = (bytes as f64 / elapsed_secs) as u64;
            parts.push(format!(
                "{} ({}/s)",
                format_bytes(bytes),
                format_bytes(rate)
            ));
        }
        if cached > 0 {
            parts.push(format!("{cached} cached"));
        }
        if let Some(pkg) = current_pkg {
            parts.push(truncate_label(pkg, 22));
        }
        let msg = if parts.is_empty() {
            String::new()
        } else {
            format!("{} ", truncate_label(&parts.join(" · "), 26))
        };
        self.main.set_message(msg);
    }

    pub(super) fn summary_message(&self) -> String {
        let bytes = self.bytes_downloaded.load(Relaxed);
        let cached = self.cached_count.load(Relaxed);
        let downloaded = self.downloaded_count.load(Relaxed);
        let git = self.git_count.load(Relaxed);

        if let Some(single) = &self.single_label {
            let suffix = if bytes > 0 {
                format!(" ({})", format_bytes(bytes))
            } else if cached > 0 {
                " (cached)".into()
            } else {
                String::new()
            };
            return format!("{} {single}{suffix}", self.action_past);
        }

        let noun = if self.total == 1 {
            "package"
        } else {
            "packages"
        };
        let mut details = Vec::new();
        if bytes > 0 {
            details.push(format!("{} downloaded", format_bytes(bytes)));
        } else if downloaded > 0 {
            details.push(format!("{downloaded} downloaded"));
        }
        if git > 0 {
            details.push(format!("{git} from source"));
        }
        if cached > 0 {
            if cached == self.total && bytes == 0 && git == 0 {
                details.push("all cached".into());
            } else {
                details.push(format!("{cached} cached"));
            }
        }
        if details.is_empty() {
            format!("{} {} {noun}", self.action_past, self.total)
        } else {
            format!(
                "{} {} {noun} ({})",
                self.action_past,
                self.total,
                details.join(", ")
            )
        }
    }

    pub(super) fn finish(self) {
        self.finished.store(true, Relaxed);
        if !self.active {
            return;
        }
        let summary = self.summary_message();
        self.main.finish_and_clear();
        let _ = self.multi.clear();
        let line = finished_line(self.color, &summary, self.started.elapsed());
        eprintln!("{line}");
    }
}

impl Drop for PackageProgress {
    fn drop(&mut self) {
        if self.active && !self.finished.load(Relaxed) {
            self.main.finish_and_clear();
            let _ = self.multi.clear();
        }
    }
}

/// RAII guard for a single active network download / extraction child bar.
pub(super) struct ActiveTransfer<'a> {
    parent: &'a PackageProgress,
    bar: Option<ProgressBar>,
    has_total: bool,
    last_bytes: u64,
}

impl ActiveTransfer<'_> {
    /// Set total expected bytes (from HTTP Content-Length) and switch to a determinate bar.
    pub(super) fn set_total_bytes(&mut self, total: u64) {
        if total == 0 {
            return;
        }
        let Some(bar) = &self.bar else {
            return;
        };
        if !self.has_total {
            self.has_total = true;
            let template = if self.parent.color {
                "    \x1b[36m↓\x1b[0m {prefix:<22.dim} [{bar:12.green/dark_gray}] {bytes:>8}/{total_bytes:<8} {bytes_per_sec}"
            } else {
                "    ↓ {prefix:<22} [{bar:12}] {bytes:>8}/{total_bytes:<8} {bytes_per_sec}"
            };
            bar.set_style(
                ProgressStyle::with_template(template)
                    .expect("valid determinate download template")
                    .progress_chars(BAR_CHARS),
            );
        }
        bar.set_length(total);
        bar.set_position(self.last_bytes.min(total));
    }

    /// Record bytes received in a transfer chunk.
    pub(super) fn add_written_bytes(&mut self, chunk_len: u64) {
        if chunk_len == 0 {
            return;
        }
        self.last_bytes += chunk_len;
        self.parent.add_bytes(chunk_len);
        if let Some(bar) = &self.bar {
            bar.set_position(self.last_bytes);
        }
    }

    /// Reset per-attempt counters on HTTP redirect or retry.
    pub(super) fn reset_attempt(&mut self) {
        self.has_total = false;
        self.last_bytes = 0;
        if let Some(bar) = &self.bar {
            let template = if self.parent.color {
                "    \x1b[36m↓\x1b[0m {prefix:<22.dim} {bytes:>9} ({bytes_per_sec})"
            } else {
                "    ↓ {prefix:<22} {bytes:>9} ({bytes_per_sec})"
            };
            bar.set_style(
                ProgressStyle::with_template(template)
                    .expect("valid indeterminate download template")
                    .tick_strings(SPINNER_TICKS),
            );
            bar.set_position(0);
        }
    }

    /// Transition child bar to extracting status while archive unpack runs.
    pub(super) fn set_extracting(&mut self) {
        let Some(bar) = &self.bar else {
            return;
        };
        let template = if self.parent.color {
            "    \x1b[33m⚙\x1b[0m {prefix:<22.dim} extracting..."
        } else {
            "    * {prefix:<22} extracting..."
        };
        bar.set_style(ProgressStyle::with_template(template).expect("valid extracting template"));
        bar.tick();
    }
}

impl Drop for ActiveTransfer<'_> {
    fn drop(&mut self) {
        if let Some(bar) = self.bar.take() {
            bar.finish_and_clear();
            self.parent.multi.remove(&bar);
            self.parent.active_slots.fetch_sub(1, Relaxed);
        }
    }
}

pub(super) fn truncate_label(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    if max_chars <= 1 {
        return "…".into();
    }
    let prefix: String = text.chars().take(max_chars - 1).collect();
    format!("{prefix}…")
}

pub(super) fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let value = bytes as f64;
    if value >= GIB {
        format!("{:.2} GiB", value / GIB)
    } else if value >= MIB {
        format!("{:.1} MiB", value / MIB)
    } else if value >= KIB {
        format!("{:.1} KiB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn format_duration(duration: Duration) -> String {
    let secs = duration.as_secs_f64();
    if secs < 1.0 {
        format!("{}ms", duration.as_millis())
    } else if secs < 60.0 {
        format!("{secs:.1}s")
    } else {
        let total = duration.as_secs();
        format!("{}m {}s", total / 60, total % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use indicatif::TermLike;
    use std::fmt::Debug;
    use std::io;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct MockTerm {
        output: Arc<Mutex<Vec<String>>>,
    }

    impl Debug for MockTerm {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("MockTerm").finish()
        }
    }

    impl TermLike for MockTerm {
        fn move_cursor_up(&self, _n: usize) -> io::Result<()> {
            Ok(())
        }
        fn move_cursor_down(&self, _n: usize) -> io::Result<()> {
            Ok(())
        }
        fn move_cursor_right(&self, _n: usize) -> io::Result<()> {
            Ok(())
        }
        fn move_cursor_left(&self, _n: usize) -> io::Result<()> {
            Ok(())
        }
        fn write_line(&self, s: &str) -> io::Result<()> {
            self.output.lock().unwrap().push(s.to_owned());
            Ok(())
        }
        fn write_str(&self, s: &str) -> io::Result<()> {
            self.output.lock().unwrap().push(s.to_owned());
            Ok(())
        }
        fn clear_line(&self) -> io::Result<()> {
            Ok(())
        }
        fn flush(&self) -> io::Result<()> {
            Ok(())
        }
        fn width(&self) -> u16 {
            120
        }
    }

    #[test]
    fn settings_respect_disabling_flags() {
        let base = Settings::new();
        assert!(
            !Settings {
                no_progress: true,
                ..base
            }
            .should_render()
        );
        assert!(
            !Settings {
                no_ansi: true,
                ..base
            }
            .should_render()
        );
        assert!(
            !Settings {
                quiet: true,
                ..base
            }
            .should_render()
        );
        assert!(
            !Settings {
                no_ansi: true,
                ..base
            }
            .use_color()
        );
    }

    #[test]
    fn scope_guard_restores_previous_settings() {
        assert_eq!(current(), Settings::new());
        {
            let _outer = enter(Settings {
                no_progress: true,
                verbose: true,
                ..Settings::new()
            });
            assert!(current().no_progress);
            assert!(current().verbose);
            {
                let _inner = enter(Settings {
                    quiet: true,
                    ..Settings::new()
                });
                assert!(current().quiet);
                assert!(!current().verbose);
            }
            assert!(!current().quiet);
            assert!(current().verbose);
        }
        assert_eq!(current(), Settings::new());
    }

    #[test]
    fn formatting_helpers_handle_edges() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GiB");
        assert_eq!(format_duration(Duration::from_millis(42)), "42ms");
        assert_eq!(format_duration(Duration::from_millis(2450)), "2.5s");
        assert_eq!(format_duration(Duration::from_secs(75)), "1m 15s");
        assert_eq!(truncate_label("symfony/console", 20), "symfony/console");
        assert_eq!(
            truncate_label("dealerdirect/phpcodesniffer", 12),
            "dealer direc"
                .replace(' ', "")
                .chars()
                .take(11)
                .collect::<String>()
                + "…"
        );
    }

    #[test]
    fn package_progress_renders_bars_and_caps_active_slots() {
        let term = MockTerm::default();
        let target = ProgressDrawTarget::term_like_with_hz(Box::new(term.clone()), 60);
        let progress = PackageProgress::with_target(
            "Installing",
            "Installed",
            6,
            None,
            true,
            false,
            false,
            target,
        );
        assert!(progress.is_active());
        assert!(!progress.show_item_lines());

        // Claim 5 transfers; only MAX_ACTIVE_DOWNLOAD_BARS (4) child bars are created.
        let mut transfers = Vec::new();
        for idx in 0..5 {
            transfers.push(progress.begin_transfer(&format!("vendor/pkg-{idx}"), "1.0.0"));
        }
        assert_eq!(
            progress.active_slots.load(Relaxed),
            MAX_ACTIVE_DOWNLOAD_BARS
        );
        transfers[0].set_total_bytes(2048);
        transfers[0].add_written_bytes(1024);
        transfers[0].set_extracting();
        // 5th transfer has no child bar, but still updates aggregate byte count!
        transfers[4].add_written_bytes(4096);
        assert_eq!(progress.bytes_downloaded.load(Relaxed), 1024 + 4096);

        drop(transfers);
        assert_eq!(progress.active_slots.load(Relaxed), 0);

        progress.complete_downloaded("vendor/pkg-0");
        progress.complete_cached("vendor/pkg-1");
        let summary = progress.summary_message();
        assert!(summary.contains("Installed 6 packages"), "{summary}");
        assert!(summary.contains("5.0 KiB downloaded"), "{summary}");
        assert!(summary.contains("1 cached"), "{summary}");

        // Confirm indicatif actually rendered lines containing the bar and prefix.
        let rendered = term.output.lock().unwrap().join("\n");
        assert!(rendered.contains("Installing"), "{rendered}");
        assert!(rendered.contains("vendor/pkg-0"), "{rendered}");
        // Monochrome mode must emit zero ANSI color escapes.
        assert!(
            !rendered.contains("\x1b["),
            "unexpected ANSI in monochrome: {rendered:?}"
        );
    }

    #[test]
    fn summary_formats_single_package_and_all_cached() {
        let single = PackageProgress::with_target(
            "Installing",
            "Installed",
            1,
            Some("laravel/laravel (v13.11.0)".into()),
            false,
            false,
            false,
            ProgressDrawTarget::hidden(),
        );
        {
            let mut t = single.begin_transfer("laravel/laravel", "v13.11.0");
            t.set_total_bytes(2048);
            t.add_written_bytes(2048);
            t.reset_attempt();
            t.add_written_bytes(1024);
        }
        single.complete_downloaded("laravel/laravel");
        assert_eq!(
            single.summary_message(),
            "Installed laravel/laravel (v13.11.0) (3.0 KiB)"
        );

        let cached = PackageProgress::with_target(
            "Installing",
            "Installed",
            3,
            None,
            false,
            false,
            false,
            ProgressDrawTarget::hidden(),
        );
        cached.complete_cached("a/a");
        cached.complete_cached("b/b");
        cached.complete_cached("c/c");
        assert_eq!(
            cached.summary_message(),
            "Installed 3 packages (all cached)"
        );
    }

    #[test]
    fn spinner_renders_and_clears_cleanly() {
        let term = MockTerm::default();
        let target = ProgressDrawTarget::term_like_with_hz(Box::new(term.clone()), 60);
        let spinner = Spinner::with_target("Resolving dependencies", true, false, target);
        spinner.bar.tick();
        spinner.clear();
        let rendered = term.output.lock().unwrap().join("\n");
        assert!(rendered.contains("Resolving dependencies"), "{rendered}");
    }

    #[test]
    fn metadata_progress_records_and_renders() {
        let term = MockTerm::default();
        let target = ProgressDrawTarget::term_like_with_hz(Box::new(term.clone()), 60);
        let meta = MetadataProgress::with_target(true, false, target);
        meta.record_package("symfony/console");
        meta.record_package("psr/log");
        assert_eq!(meta.fetched.load(Relaxed), 2);
        let rendered = term.output.lock().unwrap().join("\n");
        assert!(rendered.contains("Fetching metadata"), "{rendered}");
    }
}
