//! Opt-in host-only compiler search experiments. Production builds do not use this module.
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct SearchConfig {
    pub rounds: usize,
    pub unions: usize,
    pub extra_nodes: usize,
    pub greedy: bool,
    /// Use the additive selector without duration/geometry work inference.
    pub simple: bool,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            rounds: 20,
            unions: 64,
            extra_nodes: 512,
            greedy: true,
            simple: true,
        }
    }
}

#[derive(Debug, Default)]
pub struct SearchStats {
    pub scopes: usize,
    pub iterations: usize,
    pub unions: usize,
    pub fuel_exhausted: usize,
    pub saturated: usize,
    pub iteration_limited: usize,
    pub node_limited: usize,
    pub other_stop: usize,
    pub enodes: usize,
    pub eclasses: usize,
    pub scope_witnesses: usize,
    pub scheduled_candidates: usize,
    pub show_assignments: usize,
    pub feasible_assignments: usize,
    pub scope_saturation: Duration,
    pub show_saturation: Duration,
    pub show_extraction: Duration,
    pub emission: Duration,
}

thread_local! {
    static CONFIG: Cell<SearchConfig> = Cell::new(SearchConfig::default());
    static STATS: RefCell<Option<SearchStats>> = const { RefCell::new(None) };
}

pub(crate) fn config() -> SearchConfig {
    CONFIG.with(Cell::get)
}

pub fn with_config<T>(config: SearchConfig, f: impl FnOnce() -> T) -> T {
    struct Restore(SearchConfig);
    impl Drop for Restore {
        fn drop(&mut self) {
            CONFIG.set(self.0);
        }
    }
    let _restore = Restore(CONFIG.replace(config));
    f()
}

/// A separate profiled run, not used for Criterion timing.
pub fn profile<T>(f: impl FnOnce() -> T) -> (T, SearchStats) {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            STATS.with_borrow_mut(|s| {
                let _ = s.take();
            });
        }
    }
    STATS.with_borrow_mut(|s| {
        assert!(s.is_none(), "nested search profiling");
        *s = Some(SearchStats::default());
    });
    let _clear = Clear;
    let result = f();
    let stats = STATS.with_borrow_mut(|s| s.take().unwrap_or_default());
    (result, stats)
}

pub(crate) fn record(f: impl FnOnce(&mut SearchStats)) {
    STATS.with_borrow_mut(|s| {
        if let Some(stats) = s {
            f(stats);
        }
    });
}

pub(crate) struct Timer {
    start: Option<Instant>,
    field: fn(&mut SearchStats) -> &mut Duration,
}

pub(crate) fn timer(field: fn(&mut SearchStats) -> &mut Duration) -> Timer {
    Timer {
        start: STATS.with_borrow(|s| s.as_ref().map(|_| Instant::now())),
        field,
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if let Some(start) = self.start {
            record(|s| *(self.field)(s) += start.elapsed());
        }
    }
}

thread_local! {
    static DISABLED_RULE: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// Diagnostic only: isolate a discrepancy by removing a single equation.
pub fn without_rule<T>(rule: &'static str, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<&'static str>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DISABLED_RULE.set(self.0);
        }
    }
    let _restore = Restore(DISABLED_RULE.replace(Some(rule)));
    f()
}

pub(crate) fn rule_enabled(rule: &str) -> bool {
    DISABLED_RULE.with(|disabled| disabled.get() != Some(rule))
}
