use std::cell::RefCell;
use std::env;
use std::io::IsTerminal;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};

const MAX_PACKAGE_LANES: usize = 6;
const MAX_METADATA_LANES: usize = 4;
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
    env::var_os(name).is_some_and(|value| !value.is_empty() && value != "0")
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

fn idle_lane_style(connector: &'static str, color: bool) -> ProgressStyle {
    let template = if color {
        format!("    \x1b[2m{connector} ·\x1b[0m")
    } else {
        format!("    {connector} ·")
    };
    ProgressStyle::with_template(&template).expect("valid idle lane template")
}

struct LaneSlot {
    bar: ProgressBar,
    connector: &'static str,
    occupied: AtomicBool,
}

impl LaneSlot {
    fn new(bar: ProgressBar, connector: &'static str, color: bool) -> Self {
        bar.set_style(idle_lane_style(connector, color));
        bar.tick();
        Self {
            bar,
            connector,
            occupied: AtomicBool::new(false),
        }
    }

    fn try_claim(&self) -> bool {
        self.occupied
            .compare_exchange(false, true, Relaxed, Relaxed)
            .is_ok()
    }

    fn release(&self, color: bool) {
        self.bar.set_style(idle_lane_style(self.connector, color));
        self.bar.set_prefix("");
        self.bar.set_message("");
        self.bar.tick();
        self.occupied.store(false, Relaxed);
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

/// Multi-lane live progress tracker for parallel Composer repository metadata fetches.
pub(super) struct MetadataProgress {
    multi: MultiProgress,
    main: ProgressBar,
    lanes: Mutex<Vec<LaneSlot>>,
    active: bool,
    color: bool,
    started: Instant,
    fetched: AtomicUsize,
    in_flight: AtomicUsize,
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
        let multi = MultiProgress::with_draw_target(target);
        let main = multi.add(ProgressBar::new_spinner());
        if active {
            let template = if color {
                "  {spinner:.cyan.bold} {prefix:.bold} {pos} fetched {msg:.dim}\x1b[2m({elapsed})\x1b[0m"
            } else {
                "  {spinner} {prefix} {pos} fetched {msg}({elapsed})"
            };
            main.set_style(
                ProgressStyle::with_template(template)
                    .expect("valid metadata template")
                    .tick_strings(SPINNER_TICKS),
            );
            main.set_prefix("Fetching metadata");
            main.enable_steady_tick(TICK_INTERVAL);
        }
        Self {
            multi,
            main,
            lanes: Mutex::new(Vec::new()),
            active,
            color,
            started: Instant::now(),
            fetched: AtomicUsize::new(0),
            in_flight: AtomicUsize::new(0),
            finished: AtomicBool::new(false),
        }
    }

    /// Ensure up to `MAX_METADATA_LANES` concurrent lanes exist when fetching multiple packages.
    pub(super) fn prepare_lanes(&self, batch_size: usize) {
        if !self.active || batch_size <= 1 {
            return;
        }
        let target_lanes = batch_size.min(MAX_METADATA_LANES);
        let mut lanes = self.lanes.lock().unwrap();
        if lanes.len() >= target_lanes {
            return;
        }
        // Rebuild connector labels cleanly if growing from a smaller batch.
        for lane in lanes.drain(..) {
            lane.bar.finish_and_clear();
            self.multi.remove(&lane.bar);
        }
        for idx in 0..target_lanes {
            let connector = if idx + 1 == target_lanes {
                "└─"
            } else {
                "├─"
            };
            let pb = self.multi.add(ProgressBar::new_spinner());
            lanes.push(LaneSlot::new(pb, connector, self.color));
        }
    }

    /// Claim a concurrent metadata lane while fetching `name`.
    pub(super) fn begin_package(&self, name: &str) -> MetadataTask<'_> {
        let active_now = self.in_flight.fetch_add(1, Relaxed) + 1;
        let lane_idx = if self.active {
            let lanes = self.lanes.lock().unwrap();
            let mut claimed = None;
            for (idx, lane) in lanes.iter().enumerate() {
                if lane.try_claim() {
                    let template = if self.color {
                        format!(
                            "    \x1b[2m{}\x1b[0m \x1b[36m⇣\x1b[0m {{msg:.dim}}",
                            lane.connector
                        )
                    } else {
                        format!("    {} ⇣ {{msg}}", lane.connector)
                    };
                    lane.bar.set_style(
                        ProgressStyle::with_template(&template).expect("valid meta lane"),
                    );
                    lane.bar.set_message(truncate_label(name, 48));
                    lane.bar.tick();
                    claimed = Some(idx);
                    break;
                }
            }
            claimed
        } else {
            None
        };
        if self.active {
            self.refresh_main(active_now, Some(name));
        }
        MetadataTask {
            parent: self,
            lane_idx,
        }
    }

    pub(super) fn record_package(&self, name: &str) {
        let count = self.fetched.fetch_add(1, Relaxed) + 1;
        if self.active {
            self.main.set_position(count as u64);
            let active_now = self.in_flight.load(Relaxed);
            self.refresh_main(active_now, Some(name));
        }
    }

    fn refresh_main(&self, active_now: usize, current_pkg: Option<&str>) {
        let msg = if active_now > 1 {
            format!("· {active_now} active ")
        } else if let Some(pkg) = current_pkg {
            format!("· {} ", truncate_label(pkg, 26))
        } else {
            String::new()
        };
        self.main.set_message(msg);
    }

    fn clear_all(&self) {
        if let Ok(lanes) = self.lanes.lock() {
            for lane in lanes.iter() {
                lane.bar.finish_and_clear();
            }
        }
        self.main.finish_and_clear();
        let _ = self.multi.clear();
    }

    pub(super) fn finish(self) {
        self.finished.store(true, Relaxed);
        if !self.active {
            return;
        }
        let count = self.fetched.load(Relaxed);
        self.clear_all();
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
            self.clear_all();
        }
    }
}

pub(super) struct MetadataTask<'a> {
    parent: &'a MetadataProgress,
    lane_idx: Option<usize>,
}

impl Drop for MetadataTask<'_> {
    fn drop(&mut self) {
        let remaining = self
            .parent
            .in_flight
            .fetch_sub(1, Relaxed)
            .saturating_sub(1);
        if let Some(idx) = self.lane_idx.take()
            && let Ok(lanes) = self.parent.lanes.lock()
            && let Some(lane) = lanes.get(idx)
        {
            lane.release(self.parent.color);
        }
        if self.parent.active {
            self.parent.refresh_main(remaining, None);
        }
    }
}

/// Phase state for a concurrent package worker lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TaskKind {
    RestoringCache,
    Downloading,
    Extracting,
    CloningGit,
}

/// Multi-lane progress bar coordinator for parallel package download, cache restore, and extraction.
pub(super) struct PackageProgress {
    multi: MultiProgress,
    main: ProgressBar,
    lanes: Vec<LaneSlot>,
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
    in_flight: AtomicUsize,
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
        let mut lanes = Vec::new();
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
                main.set_message(format!("{} ", truncate_label(single, 26)));
            }
            main.enable_steady_tick(TICK_INTERVAL);

            let lane_count = total.min(MAX_PACKAGE_LANES);
            lanes.reserve(lane_count);
            for idx in 0..lane_count {
                let connector = if idx + 1 == lane_count {
                    "└─"
                } else {
                    "├─"
                };
                let pb = multi.add(ProgressBar::new_spinner());
                lanes.push(LaneSlot::new(pb, connector, color));
            }
        }
        Self {
            multi,
            main,
            lanes,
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
            in_flight: AtomicUsize::new(0),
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

    /// Print a status or warning line cleanly above the progress dashboard.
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

    /// Begin tracking a concurrent package operation in an available worker lane.
    pub(super) fn begin_task(
        &self,
        name: &str,
        version: &str,
        kind: TaskKind,
    ) -> ActiveTransfer<'_> {
        let active_now = self.in_flight.fetch_add(1, Relaxed) + 1;
        let label = truncate_label(&format!("{name} ({version})"), 20);
        let lane_idx = if self.active { self.claim_lane() } else { None };
        let mut transfer = ActiveTransfer {
            parent: self,
            lane_idx,
            label,
            has_total: false,
            last_bytes: 0,
        };
        transfer.apply_kind(kind);
        if self.active {
            self.refresh_summary(None, active_now);
        }
        transfer
    }

    fn claim_lane(&self) -> Option<usize> {
        for (idx, lane) in self.lanes.iter().enumerate() {
            if lane.try_claim() {
                return Some(idx);
            }
        }
        None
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
                self.refresh_summary(None, self.in_flight.load(Relaxed));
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
        self.refresh_summary(Some(name), self.in_flight.load(Relaxed));
    }

    fn refresh_summary(&self, current_pkg: Option<&str>, active_now: usize) {
        let bytes = self.bytes_downloaded.load(Relaxed);
        let cached = self.cached_count.load(Relaxed);
        let mut parts = Vec::new();
        if active_now > 1 {
            parts.push(format!("{active_now} active"));
        }
        if bytes > 0 {
            let elapsed_secs = self.started.elapsed().as_secs_f64().max(0.05);
            let rate = (bytes as f64 / elapsed_secs) as u64;
            if active_now > 1 {
                parts.push(format!("{}/s", format_bytes(rate)));
            } else {
                parts.push(format!(
                    "{} ({}/s)",
                    format_bytes(bytes),
                    format_bytes(rate)
                ));
            }
        } else if cached > 0 {
            parts.push(format!("{cached} cached"));
        }
        if active_now <= 1
            && let Some(pkg) = current_pkg
        {
            parts.push(truncate_label(pkg, 18));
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

    fn clear_all(&self) {
        for lane in &self.lanes {
            lane.bar.finish_and_clear();
        }
        self.main.finish_and_clear();
        let _ = self.multi.clear();
    }

    pub(super) fn finish(self) {
        self.finished.store(true, Relaxed);
        if !self.active {
            return;
        }
        let summary = self.summary_message();
        self.clear_all();
        let line = finished_line(self.color, &summary, self.started.elapsed());
        eprintln!("{line}");
    }
}

impl Drop for PackageProgress {
    fn drop(&mut self) {
        if self.active && !self.finished.load(Relaxed) {
            self.clear_all();
        }
    }
}

/// RAII guard for a single concurrent package task occupying one fixed worker lane.
pub(super) struct ActiveTransfer<'a> {
    parent: &'a PackageProgress,
    lane_idx: Option<usize>,
    label: String,
    has_total: bool,
    last_bytes: u64,
}

impl ActiveTransfer<'_> {
    fn lane(&self) -> Option<&LaneSlot> {
        self.lane_idx.and_then(|idx| self.parent.lanes.get(idx))
    }

    fn apply_kind(&mut self, kind: TaskKind) {
        let Some(lane_idx) = self.lane_idx else {
            return;
        };
        let lane = &self.parent.lanes[lane_idx];
        let conn = lane.connector;
        let color = self.parent.color;
        match kind {
            TaskKind::Downloading => {
                self.has_total = false;
                let template = if color {
                    format!(
                        "    \x1b[2m{conn}\x1b[0m \x1b[36m↓\x1b[0m {{prefix:<20.dim}} {{bytes:>8}} ({{bytes_per_sec}})"
                    )
                } else {
                    format!("    {conn} ↓ {{prefix:<20}} {{bytes:>8}} ({{bytes_per_sec}})")
                };
                lane.bar.set_style(
                    ProgressStyle::with_template(&template)
                        .expect("valid indeterminate download template")
                        .tick_strings(SPINNER_TICKS),
                );
                lane.bar.reset_elapsed();
                lane.bar.set_position(self.last_bytes);
            }
            TaskKind::Extracting => {
                let template = if color {
                    format!(
                        "    \x1b[2m{conn}\x1b[0m \x1b[33m⚙\x1b[0m {{prefix:<20.dim}} extracting archive…"
                    )
                } else {
                    format!("    {conn} * {{prefix:<20}} extracting archive…")
                };
                lane.bar.set_style(
                    ProgressStyle::with_template(&template).expect("valid extracting template"),
                );
            }
            TaskKind::RestoringCache => {
                let template = if color {
                    format!(
                        "    \x1b[2m{conn}\x1b[0m \x1b[35m⚡\x1b[0m {{prefix:<20.dim}} restoring cache…"
                    )
                } else {
                    format!("    {conn} ~ {{prefix:<20}} restoring cache…")
                };
                lane.bar.set_style(
                    ProgressStyle::with_template(&template).expect("valid cache restore template"),
                );
            }
            TaskKind::CloningGit => {
                let template = if color {
                    format!(
                        "    \x1b[2m{conn}\x1b[0m \x1b[34m⎇\x1b[0m {{prefix:<20.dim}} cloning source…"
                    )
                } else {
                    format!("    {conn} @ {{prefix:<20}} cloning source…")
                };
                lane.bar.set_style(
                    ProgressStyle::with_template(&template).expect("valid git clone template"),
                );
            }
        }
        lane.bar.set_prefix(self.label.clone());
        lane.bar.tick();
    }

    /// Transition lane to network download state.
    pub(super) fn set_downloading(&mut self) {
        self.last_bytes = 0;
        self.apply_kind(TaskKind::Downloading);
    }

    /// Transition lane to extracting status while archive unpack runs.
    pub(super) fn set_extracting(&mut self) {
        self.apply_kind(TaskKind::Extracting);
    }

    /// Set total expected bytes (from HTTP Content-Length) and switch to a determinate bar.
    pub(super) fn set_total_bytes(&mut self, total: u64) {
        if total == 0 {
            return;
        }
        let Some(lane_idx) = self.lane_idx else {
            return;
        };
        let lane = &self.parent.lanes[lane_idx];
        if !self.has_total {
            self.has_total = true;
            let conn = lane.connector;
            let template = if self.parent.color {
                format!(
                    "    \x1b[2m{conn}\x1b[0m \x1b[36m↓\x1b[0m {{prefix:<20.dim}} [{{bar:12.green/dark_gray}}] {{bytes:>8}}/{{total_bytes:<8}} {{bytes_per_sec}}"
                )
            } else {
                format!(
                    "    {conn} ↓ {{prefix:<20}} [{{bar:12}}] {{bytes:>8}}/{{total_bytes:<8}} {{bytes_per_sec}}"
                )
            };
            lane.bar.set_style(
                ProgressStyle::with_template(&template)
                    .expect("valid determinate download template")
                    .progress_chars(BAR_CHARS),
            );
            lane.bar.set_prefix(self.label.clone());
        }
        lane.bar.set_length(total);
        lane.bar.set_position(self.last_bytes.min(total));
    }

    /// Record bytes received in a transfer chunk.
    pub(super) fn add_written_bytes(&mut self, chunk_len: u64) {
        if chunk_len == 0 {
            return;
        }
        self.last_bytes += chunk_len;
        self.parent.add_bytes(chunk_len);
        if let Some(lane) = self.lane() {
            lane.bar.set_position(self.last_bytes);
        }
    }

    /// Reset per-attempt counters on HTTP redirect or retry.
    pub(super) fn reset_attempt(&mut self) {
        self.last_bytes = 0;
        if self.has_total {
            self.apply_kind(TaskKind::Downloading);
        } else if let Some(lane) = self.lane() {
            lane.bar.set_position(0);
        }
    }
}

impl Drop for ActiveTransfer<'_> {
    fn drop(&mut self) {
        let remaining = self
            .parent
            .in_flight
            .fetch_sub(1, Relaxed)
            .saturating_sub(1);
        if let Some(idx) = self.lane_idx.take()
            && let Some(lane) = self.parent.lanes.get(idx)
        {
            lane.release(self.parent.color);
        }
        if self.parent.active {
            self.parent.refresh_summary(None, remaining);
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
            80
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
    fn package_progress_renders_concurrent_lanes_and_caps_slots() {
        let term = MockTerm::default();
        let target = ProgressDrawTarget::term_like_with_hz(Box::new(term.clone()), 60);
        let progress = PackageProgress::with_target(
            "Installing",
            "Installed",
            8,
            None,
            true,
            false,
            false,
            target,
        );
        assert!(progress.is_active());
        assert!(!progress.show_item_lines());
        assert_eq!(progress.lanes.len(), MAX_PACKAGE_LANES);

        // Claim 8 concurrent tasks across 6 visual lanes; verify active count & slot cap.
        let mut transfers = Vec::new();
        for idx in 0..8 {
            let kind = match idx % 4 {
                0 => TaskKind::Downloading,
                1 => TaskKind::RestoringCache,
                2 => TaskKind::Extracting,
                _ => TaskKind::CloningGit,
            };
            transfers.push(progress.begin_task(&format!("vendor/pkg-{idx}"), "1.0.0", kind));
        }
        assert_eq!(progress.in_flight.load(Relaxed), 8);
        let occupied = progress
            .lanes
            .iter()
            .filter(|lane| lane.occupied.load(Relaxed))
            .count();
        assert_eq!(occupied, MAX_PACKAGE_LANES);
        std::thread::sleep(Duration::from_millis(25));
        progress.main.tick();

        transfers[0].set_total_bytes(2048);
        transfers[0].add_written_bytes(1024);
        transfers[0].set_extracting();
        // Overflow task (index 7, no visual lane) still contributes aggregate bytes.
        transfers[7].add_written_bytes(4096);
        assert_eq!(progress.bytes_downloaded.load(Relaxed), 1024 + 4096);

        drop(transfers);
        assert_eq!(progress.in_flight.load(Relaxed), 0);
        assert!(
            progress
                .lanes
                .iter()
                .all(|lane| !lane.occupied.load(Relaxed))
        );

        progress.complete_downloaded("vendor/pkg-0");
        progress.complete_cached("vendor/pkg-1");
        let summary = progress.summary_message();
        assert!(summary.contains("Installed 8 packages"), "{summary}");
        assert!(summary.contains("5.0 KiB downloaded"), "{summary}");
        assert!(summary.contains("1 cached"), "{summary}");

        let rendered = term.output.lock().unwrap().join("\n");
        assert!(rendered.contains("Installing"), "{rendered}");
        assert!(rendered.contains("├─"), "{rendered}");
        assert!(rendered.contains("└─"), "{rendered}");
        assert!(rendered.contains("8 active"), "{rendered}");
        assert!(rendered.contains("vendor/pkg-0"), "{rendered}");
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
            let mut t = single.begin_task("laravel/laravel", "v13.11.0", TaskKind::Downloading);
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
    fn metadata_progress_renders_concurrent_lanes() {
        let term = MockTerm::default();
        let target = ProgressDrawTarget::term_like_with_hz(Box::new(term.clone()), 60);
        let meta = MetadataProgress::with_target(true, false, target);
        meta.prepare_lanes(6);
        let _t1 = meta.begin_package("symfony/console");
        let _t2 = meta.begin_package("psr/log");
        assert_eq!(meta.in_flight.load(Relaxed), 2);
        drop(_t1);
        meta.record_package("symfony/console");
        drop(_t2);
        meta.record_package("psr/log");
        assert_eq!(meta.fetched.load(Relaxed), 2);
        assert_eq!(meta.in_flight.load(Relaxed), 0);
        let rendered = term.output.lock().unwrap().join("\n");
        assert!(rendered.contains("Fetching metadata"), "{rendered}");
        assert!(rendered.contains("├─"), "{rendered}");
        assert!(rendered.contains("⇣"), "{rendered}");
        assert!(rendered.contains("2 active"), "{rendered}");
    }
}
