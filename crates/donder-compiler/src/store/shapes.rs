//! Resource table profiles, shape coefficient references, and curve-window
//! descriptors used during binding, packaging, and e-saturation.
use crate::optimize::Band;
pub(crate) use donder_esat::confluent::reciprocal;
use donder_esat::{engine::Term, runtime::Applied};
use donder_language::{scalar, values::Value};
use indexmap::Equivalent;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

/// Summary of a fixed curve or gradient table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TableProfile {
    pub(crate) len: usize,
    pub(crate) flat: bool,
    pub(crate) ordered: bool,
    pub(crate) unit: bool,
}

impl TableProfile {
    pub(crate) fn is_unit_table(self) -> bool {
        self.ordered && self.unit
    }
}

/// Profile a curve or gradient value.
pub(crate) fn profile_table(v: &Value) -> Option<TableProfile> {
    match v {
        Value::Curve(c) => {
            let n = c.points.len();
            let mut flat = true;
            let mut ordered = true;
            let mut unit = true;
            let first = c
                .points
                .first()
                .map(|p| scalar::numeric(Value::Float(p.value)));
            for i in 0..n {
                let pt = c.points[i];
                let x = scalar::numeric(Value::Float(pt.value));
                let p = scalar::numeric(Value::Float(pt.position));
                if let Some(ref a) = first
                    && x != *a
                {
                    flat = false;
                }
                if i > 0 {
                    let prev = scalar::numeric(Value::Float(c.points[i - 1].position));
                    if !Band::datum(&prev).entirely_less(Band::datum(&p)) {
                        ordered = false;
                    }
                }
                if !Band::datum(&x).covers(0.0, 1.0) {
                    unit = false;
                }
            }
            Some(TableProfile {
                len: n,
                flat,
                ordered,
                unit,
            })
        }
        Value::Gradient(g) => {
            let n = g.stops.len();
            let mut flat = true;
            let mut ordered = true;
            let mut unit = true;
            let first = g
                .stops
                .first()
                .map(|s| scalar::numeric(Value::Color(s.color)));
            for i in 0..n {
                let stop = &g.stops[i];
                let x = scalar::numeric(Value::Color(stop.color));
                let p = scalar::numeric(Value::Float(stop.position));
                if let Some(ref a) = first
                    && x != *a
                {
                    flat = false;
                }
                if i > 0 {
                    let prev = scalar::numeric(Value::Float(g.stops[i - 1].position));
                    if !Band::datum(&prev).entirely_less(Band::datum(&p)) {
                        ordered = false;
                    }
                }
                if !Band::datum(&p).covers(0.0, 1.0) {
                    unit = false;
                }
            }
            Some(TableProfile {
                len: n,
                flat,
                ordered,
                unit,
            })
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CoeffRef {
    Slot(u32),
    NegOne,
    Zero,
    One,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CurveShape {
    Empty,
    Flat {
        value: CoeffRef,
    },
    Linear {
        sample: Option<[CoeffRef; 4]>,
        integral: Option<[CoeffRef; 6]>,
        crossing: Option<[CoeffRef; 4]>,
    },
    Step {
        step: Option<[CoeffRef; 4]>,
        crossing: Option<(bool, [CoeffRef; 6])>,
    },
    Exp {
        sample: Option<[CoeffRef; 5]>,
        integral: Option<[CoeffRef; 6]>,
        crossing: Option<[CoeffRef; 8]>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CurveInfo {
    pub(crate) profile: TableProfile,
    pub(crate) shape: CurveShape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GradientInfo {
    pub(crate) profile: TableProfile,
    pub(crate) slot0: CoeffRef,
    pub(crate) stops: Option<(bool, [CoeffRef; 3])>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WindowKind {
    Shifted {
        curve: Applied<Term>,
        at: Applied<Term>,
    },
    Live(Applied<Term>),
}

/// Structural hash key for [`WindowCtx`] capturing curve-window descriptors
/// expanded during instantiation and control freezing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CtxKey {
    pub(crate) windows: Box<[(Applied<Term>, WindowKind)]>,
}

impl Hash for CtxKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.windows.as_ref().hash(state);
    }
}

/// Borrowed view of [`CtxKey`] for zero-allocation map lookups.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CtxKeyRef<'a> {
    pub(crate) windows: &'a [(Applied<Term>, WindowKind)],
}

impl CtxKeyRef<'_> {
    pub(crate) fn to_owned_key(self) -> CtxKey {
        CtxKey {
            windows: self.windows.into(),
        }
    }
}

impl Hash for CtxKeyRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.windows.hash(state);
    }
}

impl Equivalent<CtxKey> for CtxKeyRef<'_> {
    fn equivalent(&self, key: &CtxKey) -> bool {
        self.windows == key.windows.as_ref()
    }
}

/// Optional call-scoped context for curve-window syntactic expansion during
/// instantiation and control freezing.
#[derive(Clone, Debug)]
pub(crate) struct WindowCtx {
    pub(crate) windows: HashMap<Applied<Term>, WindowKind>,
}
