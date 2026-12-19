//! This policy sees only a complete derivation. Every counter remains
//! independent until here, including in duration-weighted show totals.
use super::{Totals, Work};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Estimate {
    pub events: Totals,
    pub image: usize,
    pub workspace: usize,
}

/// Exact capacity is allowed. A positive pressure gives an increasing
/// soft charge before the hard limit, with one byte of boundary slack.
#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryPolicy {
    pub limit: Option<usize>,
    pub pressure: u64,
}
impl MemoryPolicy {
    fn charge(self, bytes: usize) -> Option<u128> {
        let Some(limit) = self.limit else {
            return Some(0);
        };
        let spare = limit.checked_sub(bytes)?;
        Some(u128::from(self.pressure) * bytes as u128 / (spare as u128 + 1))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Target {
    /// Counts are additive. Detailed arithmetic counters refine the
    /// scalar/row totals. Give them zero weight to charge only the totals.
    pub weights: Work,
    pub image: MemoryPolicy,
    pub workspace: MemoryPolicy,
    /// Optional replacement for the dot product, evaluated before pruning.
    /// The separate capacity checks and pressure charges still apply.
    pub objective: Option<fn(&Estimate) -> u128>,
}
impl Default for Target {
    fn default() -> Self {
        Self {
            weights: Work {
                dispatches: 1,
                scalar_ops: 1,
                lane_ops: 1,
                runs: 1,
                filter_lanes: 1,
                iterations: 1,
                combines: 1,
                search_probes: 1,
                transcendentals: 16,
                resource_queries: 1,
                gradient_samples: 1,
                signal_reads: 1,
                geometry: 1,
                output: 1,
                composed: 1,
                random: 1,
                hashes: 1,
                hash_probes: 1,
                key_tests: 1,
                tile_tests: 1,
                distances: 1,
                clip_checks: 1,
                clip_calls: 1,
                layer_visits: 1,
                operator_calls: 1,
                signal_visits: 1,
                fills: 1,
                mix_pixels: 1,
                ..Work::default()
            },
            image: MemoryPolicy::default(),
            workspace: MemoryPolicy::default(),
            objective: None,
        }
    }
}
impl Target {
    pub fn loss(&self, c: &Estimate) -> Option<u128> {
        let image = self.image.charge(c.image)?;
        let workspace = self.workspace.charge(c.workspace)?;
        let score = self.objective.map_or_else(
            || c.events.weighted(&self.weights),
            |objective| objective(c),
        );
        Some(score.saturating_add(image).saturating_add(workspace))
    }
}
