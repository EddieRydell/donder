//! Checked declarations and calling conventions at the boundary of
//! the native egglog database. Bodies identify roots, never host IR.
use crate::equations::checked;
use crate::optimize::native::{self, Term};
use donder_language::{ir::Param, surface::CheckedDefinition};
use egglog::EGraph;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Body {
    pub(crate) root: Term,
    pub(crate) env: i64,
    pub(crate) inputs: u32,
}

pub(crate) struct Database {
    pub(crate) eg: EGraph,
    declarations: HashMap<CheckedDefinition, Body>,
    signatures: Vec<Vec<Param>>,
    conventions: HashMap<u64, Vec<i64>>,
}

impl Default for Database {
    fn default() -> Self {
        Self {
            eg: native::fresh(),
            declarations: HashMap::new(),
            signatures: Vec::new(),
            conventions: HashMap::new(),
        }
    }
}

impl Database {
    pub(crate) fn definition(&mut self, d: &CheckedDefinition) -> Body {
        *self.declarations.entry(d.clone()).or_insert_with(|| {
            let g = d.body().graph;
            let env = self.signatures.len() as i64;
            self.signatures.push(g.params().to_vec());
            let root = native::lower(&mut self.eg, env, d);
            Body {
                root,
                env,
                inputs: g.inputs(),
            }
        })
    }
    /// The caller owns the slot layout. Different layouts may have
    /// different automation and resource facts even with identical types.
    pub(crate) fn signature(&mut self, params: Vec<Param>) -> i64 {
        let env = self.signatures.len() as i64;
        checked(
            self.eg
                .update(|mut db| native::signature(&mut db, env, &params)),
        );
        self.signatures.push(params);
        env
    }
    /// Residual calls with the same calling convention may share a body.
    pub(crate) fn convention(&mut self, params: Vec<Param>) -> i64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for p in &params {
            p.ty.hash(&mut h);
            p.domain.hash(&mut h);
            p.range
                .map(|(a, b)| ((a + 0.0).to_bits(), (b + 0.0).to_bits()))
                .hash(&mut h);
        }
        let key = h.finish();
        if let Some(env) = self
            .conventions
            .get(&key)
            .and_then(|ids| ids.iter().find(|&&i| self.params(i) == params))
        {
            return *env;
        }
        let env = self.signature(params);
        self.conventions.entry(key).or_default().push(env);
        env
    }
    pub(crate) fn params(&self, env: i64) -> &[Param] {
        &self.signatures[env as usize]
    }

    pub(crate) fn selected(
        &self,
        body: Body,
        slots: Option<&[usize]>,
    ) -> (crate::vm::Selection, donder_language::ir::Node) {
        crate::vm::selection::select(
            &self.eg,
            body.root,
            self.params(body.env),
            body.inputs,
            slots,
        )
    }
}

/// Observe the source program before any optional or required transformations.
#[cfg(any(test, feature = "tooling"))]
pub(crate) fn inspect(d: &CheckedDefinition) -> (crate::vm::Selection, donder_language::ir::Node) {
    let mut db = Database::default();
    let body = db.definition(d);
    native::analyze(&mut db.eg);
    db.selected(body, None)
}
