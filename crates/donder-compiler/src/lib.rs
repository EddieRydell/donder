//! Equality saturation, target selection and a single winning emission.
#![forbid(unsafe_code)]

mod assets;
mod diagnostics;
mod extract;
mod geometry;
mod graph;
mod projection;
mod routing;
mod static_rules;

use donder_ir::{ExprId, Program};
use donder_machine::{Encoder, Error, Executable, Width};
use graph::Rule;

#[derive(Clone, Copy, Debug)]
pub enum Profile {
    Desktop,
    ClassicEsp32,
}
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub profile: Profile,
    pub max_width: Width,
    pub region: u32,
}

impl Target {
    pub const DESKTOP: Self = Self {
        profile: Profile::Desktop,
        max_width: Width::Sixteen,
        region: u32::MAX,
    };
    pub const ESP32: Self = Self {
        profile: Profile::ClassicEsp32,
        max_width: Width::Sixteen,
        region: donder_machine::CLASSIC_REGION,
    };
}

#[derive(Debug, PartialEq, Eq)]
pub enum CompileError {
    Coverage(ExprId),
    Capacity {
        parts: donder_machine::Parts,
        required: u32,
        image: u32,
        workspace: u32,
        available: u32,
    },
    RowCapacity {
        root: ExprId,
        row_bytes: u64,
        available: u32,
    },
    Machine(Error),
    Device(donder_machine::DeviceLimit),
    SearchExhausted {
        rejection: Box<CompileError>,
        root: ExprId,
        examined: usize,
        available: u32,
    },
}

impl From<Error> for CompileError {
    fn from(error: Error) -> Self {
        Self::Machine(error)
    }
}

#[cfg(any(test, feature = "tooling"))]
#[derive(Debug)]
pub struct ExecutionScope {
    pub clip: Option<donder_ir::ClipId>,
    /// None denotes a uniform scope.
    pub width: Option<Width>,
    pub elements: u32,
    pub binders: Vec<donder_ir::Binder>,
    pub procedure: bool,
}

#[cfg(any(test, feature = "tooling"))]
#[derive(Debug)]
pub struct Witness {
    pub source: ExprId,
    /// Diagnostic number local to this saturation run.
    pub class: usize,
    pub rule: &'static str,
    pub scope: ExecutionScope,
    pub instruction: Option<donder_machine::Instruction>,
    /// Exclusive byte position relative to the first instruction.
    pub code_end: u32,
    pub stack_words: u32,
}

#[cfg(any(test, feature = "tooling"))]
#[derive(Debug, Default)]
pub struct Evidence {
    pub target: Option<Target>,
    pub layout: Option<donder_machine::Layout>,
    pub equalities: Vec<(usize, &'static str)>,
    pub steps: Vec<Witness>,
    pub examined: usize,
    pub rejected: usize,
    pub pruned: usize,
    /// Unique reachable IR terms before projection and structural interning.
    pub original: usize,
    pub essential: usize,
    pub optional: usize,
    pub rounds: usize,
    pub limited: bool,
    pub work: u64,
    pub emissions: usize,
}

#[derive(Default)]
pub struct Compiler {
    #[cfg(any(test, feature = "tooling"))]
    evidence: Evidence,
}

impl Compiler {
    #[cfg(any(test, feature = "tooling"))]
    pub fn evidence(&self) -> &Evidence {
        &self.evidence
    }

    pub fn compile(
        &mut self,
        program: &Program,
        target: &Target,
    ) -> Result<Executable<Vec<u8>>, CompileError> {
        let mut rules = Rule::DIRECT.to_vec();
        rules.push(Rule::Broadcast(Width::Sixteen));
        rules.push(Rule::Map(Width::Sixteen));
        rules.extend([
            Rule::BatchLayer,
            Rule::Deposit,
            Rule::MaskedDeposit,
            Rule::LayerTable,
            Rule::ReadLayer,
            Rule::Reuse,
            Rule::Fused,
            Rule::Procedure,
            Rule::Invoke,
            Rule::Table,
            Rule::ArrayRead,
            Rule::ConstantCoordinate,
            Rule::SharedCoordinate,
        ]);
        self.run(program, *target, &rules, true)
    }

    fn run(
        &mut self,
        program: &Program,
        target: Target,
        rules: &[Rule],
        optional: bool,
    ) -> Result<Executable<Vec<u8>>, CompileError> {
        #[cfg(any(test, feature = "tooling"))]
        {
            self.evidence = Evidence {
                target: Some(target),
                ..Evidence::default()
            };
        }
        let pixels =
            u32::try_from(program.definitions().pixels().len()).map_err(|_| Error::Extent)?;
        i32::try_from(pixels).map_err(|_| Error::Extent)?;
        let graph = graph::saturate(program, rules, optional);
        #[cfg(any(test, feature = "tooling"))]
        {
            self.evidence.equalities.clone_from(&graph.stats.equalities);
            self.evidence.original = graph.stats.original;
            self.evidence.essential = graph.stats.essential;
            self.evidence.optional = graph.stats.optional;
            self.evidence.rounds = graph.stats.rounds;
            self.evidence.limited = graph.stats.limited;
        }
        let chosen = extract::extract(&graph, target, program.definitions())?;
        #[cfg(any(test, feature = "tooling"))]
        {
            self.evidence.layout = Some(chosen.layout);
            self.evidence.examined = chosen.examined;
            self.evidence.rejected = chosen.rejected;
            self.evidence.pruned = chosen.pruned;
            self.evidence.work = chosen.plan.work;
            self.evidence.emissions += 1;
        }
        let mut encoder = Encoder::new(chosen.layout);
        let (actual, columns, assets) = chosen.plan.visit(
            program.definitions(),
            &graph.projection,
            |_step, instruction, _cursor, _clip| {
                #[cfg(any(test, feature = "tooling"))]
                self.evidence
                    .steps
                    .push(_step.evidence(instruction, _cursor, _clip));
                if let Some(inst) = instruction {
                    encoder.push(inst);
                }
            },
        )?;
        if actual != chosen.layout {
            return Err(Error::Extent.into());
        }
        columns.encode(program.definitions(), &graph.projection, &mut encoder)?;
        assets.encode(program.definitions(), &mut encoder)?;
        let donder_ir::Op::Show(show) = &chosen.plan.witness.erasure.op else {
            unreachable!("checked show")
        };
        routing::encode(show, &graph.projection, &mut encoder)?;
        Ok(encoder.finish()?)
    }
}

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;

#[cfg(test)]
mod tests;
