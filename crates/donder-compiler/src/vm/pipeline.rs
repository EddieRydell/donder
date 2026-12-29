//! Whole-show compilation. After saturation, extraction and emission
//! read the same frozen classes.
use crate::optimize::extract::Score;
use crate::show::Id;
use crate::{Compiler, TargetError, VmTarget};
use donder_runtime::builder::{ShowBuilder, ShowMemory, SignalHandle};
use std::collections::HashMap;

/// Builder handles and live storage are indexed by logical IDs in the show.
#[derive(Default)]
pub(crate) struct Placement<'id> {
    pub(crate) targets: indexmap::IndexSet<donder_runtime::builder::TargetHandle<'id>>,
    pub(crate) console: Option<Box<donder_runtime::builder::ConsoleProgram>>,
    pub(crate) snapshots: Vec<(u16, u32)>,
    inputs: indexmap::IndexMap<u32, donder_language::values::Value>,
}
impl Placement<'_> {
    pub(crate) fn inputs(&mut self, words: &[crate::LiveWords]) -> Vec<crate::show::LiveInput> {
        words
            .iter()
            .map(|w| {
                w.fields(|word| {
                    self.inputs
                        .insert_full(word, donder_language::values::Value::Int(word as i32))
                        .0 as u32
                })
            })
            .collect()
    }
    /// Only the VM image and its exact cost need the physical binding.
    pub(crate) fn argument<'a>(
        &'a self,
        (param, value): (
            &'a donder_language::ir::Param,
            &'a donder_language::values::Value,
        ),
    ) -> (
        &'a donder_language::values::Type,
        &'a donder_language::values::Value,
    ) {
        let v = if param.domain == donder_language::ir::Domain::INPUT {
            let donder_language::values::Value::Int(id) = value else {
                unreachable!("live input ID")
            };
            &self.inputs[*id as usize]
        } else {
            value
        };
        (&param.ty, v)
    }
}
/// The show root and its immutable playback domain are one cost subject.
pub(crate) struct Show<'a, 'id> {
    pub(crate) compiler: &'a Compiler,
    pub(crate) placement: &'a Placement<'id>,
    pub(crate) root: Id,
    pub(crate) domain: donder_runtime::builder::ShowDomain<'a, 'id>,
}

type Emission<'id> = (Option<SignalHandle<'id>>, ShowMemory);

fn fits_target(target: &VmTarget, memory: ShowMemory) -> bool {
    target.image_limit.is_none_or(|limit| memory.image <= limit)
        && target
            .workspace_limit
            .is_none_or(|limit| memory.workspace <= limit)
}

type FeasibleSelection = (HashMap<Id, Id>, HashMap<Id, Id>, Score, ShowMemory);

impl Compiler {
    fn select_within_target<'id>(
        &mut self,
        root: Id,
        placement: &Placement<'id>,
        builder: &mut ShowBuilder<'id>,
    ) -> Result<(Score, ShowMemory), TargetError> {
        let score = self.extract(root)?;
        let memory = Show {
            compiler: self,
            root,
            domain: builder.domain(),
            placement,
        }
        .memory();
        if fits_target(&self.target, memory) {
            return Ok((score, memory));
        }

        // Fastest plan exceeded target memory limits: trade runtime speed for
        // smaller candidate witnesses using Lagrangian multipliers on exact
        // function image/workspace bytes, verified against exact `Show::memory`.
        let mut img_over = self
            .target
            .image_limit
            .is_some_and(|limit| memory.image > limit);
        let mut ws_over = self
            .target
            .workspace_limit
            .is_some_and(|limit| memory.workspace > limit);

        let mut lo_scale = 0u128;
        let mut hi_scale = 0u128;
        let mut best_feasible: Option<FeasibleSelection> = None;

        let mut scale = 1u128;
        let mut probes = [0u128; 21];
        for slot in &mut probes[..20] {
            *slot = scale;
            scale = scale.saturating_mul(8);
        }
        probes[20] = 1u128 << 80;

        for &candidate_scale in &probes {
            let iw = if img_over { candidate_scale } else { 0 };
            let ww = if ws_over { candidate_scale } else { 0 };
            let s = self.extract_weighted(root, iw, ww)?;
            let m = Show {
                compiler: self,
                root,
                domain: builder.domain(),
                placement,
            }
            .memory();
            if fits_target(&self.target, m) {
                hi_scale = candidate_scale;
                best_feasible = Some((self.show.choices.clone(), self.show.chosen.clone(), s, m));
                break;
            }
            img_over |= self.target.image_limit.is_some_and(|limit| m.image > limit);
            ws_over |= self
                .target
                .workspace_limit
                .is_some_and(|limit| m.workspace > limit);
            lo_scale = candidate_scale;
        }

        let Some(mut best) = best_feasible else {
            return Err(TargetError::capacity(&self.target));
        };

        // Binary-refine the memory penalty between `lo_scale` and `hi_scale`
        // to recover the fastest feasible plan.
        for _ in 0..10 {
            if lo_scale.saturating_add(1) >= hi_scale {
                break;
            }
            let mid = lo_scale + (hi_scale - lo_scale) / 2;
            let iw = if img_over { mid } else { 0 };
            let ww = if ws_over { mid } else { 0 };
            let s = self.extract_weighted(root, iw, ww)?;
            let m = Show {
                compiler: self,
                root,
                domain: builder.domain(),
                placement,
            }
            .memory();
            if fits_target(&self.target, m) {
                hi_scale = mid;
                best = (self.show.choices.clone(), self.show.chosen.clone(), s, m);
            } else {
                lo_scale = mid;
            }
        }

        self.show.choices = best.0;
        self.show.chosen = best.1;
        Ok((best.2, best.3))
    }

    pub(crate) fn realize<'id>(
        &mut self,
        placement: Placement<'id>,
        root: Id,
        builder: &mut ShowBuilder<'id>,
        mut listing: Option<&mut String>,
    ) -> Result<Emission<'id>, TargetError> {
        self.saturate(listing.as_deref_mut());
        self.db.release_scratch();
        let (score, memory) = self.select_within_target(root, &placement, builder)?;
        if let Some(text) = listing {
            use std::fmt::Write;
            let _ = writeln!(text, "selected additive score {score}");
            if let Some(console) = &placement.console {
                let _ = writeln!(text, "{console:#?}");
            }
            self.listing(root, text);
        }
        let signal = self.place(root, builder, placement);
        Ok((signal, memory))
    }

    pub(crate) fn realize_gpu<'id>(
        &mut self,
        placement: Placement<'id>,
        root: Id,
        builder: &mut ShowBuilder<'id>,
    ) -> Result<(Option<SignalHandle<'id>>, Vec<crate::gpu::GpuProgram>), TargetError> {
        self.saturate(None);
        self.db.release_scratch();
        let _score = self.extract(root)?;
        let (signal, programs) = self.place_gpu(root, builder, placement);
        Ok((signal, programs))
    }
}
