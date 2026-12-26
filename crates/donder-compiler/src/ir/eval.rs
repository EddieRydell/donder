//! Single-shot constant/frame evaluator over [`super::Arena`].
//! Mirrors `values.egg` and `fold.rs` with zero egglog overhead.
use super::{Arena, Op, TermId, contains_free};
use crate::optimize::native::data;
use donder_language::{
    ir::{Binary, Constant, Domain, Reducer},
    sampling::clamp_array_index,
    scalar,
    values::{Type, Value},
};
use std::collections::HashMap;

const MAX_ITERATIONS: i64 = 32_768;

pub(crate) struct Evaluator<'a> {
    arena: &'a Arena,
    frame: &'a [Constant],
    binders: Vec<(TermId, Constant)>,
    cache: HashMap<TermId, Option<Constant>>,
}

impl<'a> Evaluator<'a> {
    pub(crate) fn new(arena: &'a Arena, frame: &'a [Constant]) -> Self {
        Self {
            arena,
            frame,
            binders: Vec::new(),
            cache: HashMap::new(),
        }
    }

    fn depends_on_binder(&self, t: TermId) -> bool {
        if self.binders.is_empty() {
            return false;
        }
        let free = self.arena.free(t);
        self.binders.iter().any(|(j, _)| contains_free(free, *j))
    }

    pub(crate) fn eval(&mut self, t: TermId) -> Option<Constant> {
        for (j, val) in self.binders.iter().rev() {
            if *j == t {
                return Some(val.clone());
            }
        }
        let invariant = !self.depends_on_binder(t);
        if invariant && let Some(cached) = self.cache.get(&t) {
            return cached.clone();
        }
        let res = self.eval_uncached(t);
        if invariant {
            self.cache.insert(t, res.clone());
        }
        res
    }

    fn eval_uncached(&mut self, t: TermId) -> Option<Constant> {
        match self.arena.op(t) {
            Op::Const(c) => Some(c.clone()),
            Op::Param(_, slot) => {
                if self.arena.domain(t) != Domain::PARAM {
                    return None;
                }
                self.frame.get(*slot as usize).cloned()
            }
            Op::Unary(op, a) => {
                let va = self.eval(*a)?;
                let out_ty = self.arena.ty(t).clone();
                scalar::unary(*op, &va.value).map(|x| Constant {
                    ty: out_ty,
                    value: scalar::numeric(x),
                })
            }
            Op::Binary(op, a, b) => {
                let va = self.eval(*a)?;
                let vb = self.eval(*b)?;
                let out_ty = self.arena.ty(t).clone();
                scalar::binary(*op, &va.value, &vb.value, &out_ty).map(|x| Constant {
                    ty: out_ty,
                    value: scalar::numeric(x),
                })
            }
            Op::Ternary(op, a, b, c) => {
                let va = self.eval(*a)?;
                let vb = self.eval(*b)?;
                let vc = self.eval(*c)?;
                let out_ty = self.arena.ty(t).clone();
                scalar::ternary(*op, &va.value, &vb.value, &vc.value).map(|x| Constant {
                    ty: out_ty,
                    value: scalar::numeric(x),
                })
            }
            Op::Quaternary(_, a, b, c, d) => {
                let va = self.eval(*a)?;
                let vb = self.eval(*b)?;
                let vc = self.eval(*c)?;
                let vd = self.eval(*d)?;
                data::sample(&va.value, &vb.value, &vc.value, &vd.value).map(|d| d.0)
            }
            Op::Choose(cond, a, b) => {
                let vc = self.eval(*cond)?;
                if scalar::as_bool(&vc.value)? {
                    self.eval(*a)
                } else {
                    self.eval(*b)
                }
            }
            Op::Switch(cond, arms) => {
                let vc = self.eval(*cond)?;
                let (Type::Enum(names), Value::Enum(name)) = (&vc.ty, &vc.value) else {
                    return None;
                };
                let idx = names.iter().position(|n| n == name)?;
                self.eval(*arms.get(idx)?)
            }
            Op::Pick(cond, arms) => {
                let vc = self.eval(*cond)?;
                if arms.is_empty() {
                    return None;
                }
                let idx = clamp_array_index(scalar::as_int(&vc.value)?, arms.len());
                self.eval(*arms.get(idx)?)
            }
            Op::Fold {
                reducer,
                index,
                body,
                filter,
                default,
            } => {
                let Op::Index { start, end, .. } = *self.arena.op(*index) else {
                    return None;
                };
                let lo = i64::from(scalar::as_int(&self.eval(start)?.value)?);
                let hi = i64::from(scalar::as_int(&self.eval(end)?.value)?);
                self.eval_fold(t, *reducer, *index, *body, *filter, *default, lo, hi)
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_fold(
        &mut self,
        fold_id: TermId,
        op: Reducer,
        index: TermId,
        body: TermId,
        filter: TermId,
        default: TermId,
        lo: i64,
        hi: i64,
    ) -> Option<Constant> {
        let has_filter = filter != self.arena.common.absent;
        let has_default = default != self.arena.common.absent;
        let body_ty = self.arena.ty(body).clone();
        let out_ty = self.arena.ty(fold_id).clone();
        let steps = (hi - lo).max(0);
        let limit = steps.min(MAX_ITERATIONS);

        enum Acc {
            Scalar(Option<Constant>),
            Array(Vec<Value>),
        }

        let mut acc = match op {
            Reducer::Table => {
                if steps > MAX_ITERATIONS {
                    return None;
                }
                Acc::Array(Vec::with_capacity(steps as usize))
            }
            Reducer::RunningSum => {
                if steps > MAX_ITERATIONS {
                    return None;
                }
                let mut xs = Vec::with_capacity(steps as usize + 1);
                xs.push(scalar::reduce_identity(Reducer::Sum, &body_ty)?);
                Acc::Array(xs)
            }
            Reducer::First | Reducer::Last => Acc::Scalar(None),
            Reducer::Min | Reducer::Max if body_ty == Type::Float => Acc::Scalar(None),
            _ => Acc::Scalar(Some(Constant {
                ty: out_ty.clone(),
                value: scalar::numeric(scalar::reduce_identity(op, &body_ty)?),
            })),
        };

        let mut short_circuited = false;
        for step in 0..limit {
            let iter_val = if op == Reducer::Last {
                (hi - 1) - step
            } else {
                lo + step
            };
            self.binders.push((
                index,
                Constant {
                    ty: Type::Int,
                    value: Value::Int(iter_val as i32),
                },
            ));
            let step_result = (|| -> Result<Option<Constant>, ()> {
                if has_filter {
                    let keep = self.eval(filter).ok_or(())?;
                    if !scalar::as_bool(&keep.value).ok_or(())? {
                        return Ok(None);
                    }
                }
                let y = self.eval(body).ok_or(())?;
                Ok(Some(y))
            })();
            self.binders.pop();

            let Ok(maybe_y) = step_result else {
                return None;
            };
            let Some(y) = maybe_y else {
                continue;
            };

            match op {
                Reducer::First | Reducer::Last => {
                    acc = Acc::Scalar(Some(y));
                    short_circuited = true;
                    break;
                }
                Reducer::Any => {
                    if scalar::as_bool(&y.value)? {
                        return Some(Constant {
                            ty: Type::Bool,
                            value: Value::Bool(true),
                        });
                    }
                }
                Reducer::All => {
                    if !scalar::as_bool(&y.value)? {
                        return Some(Constant {
                            ty: Type::Bool,
                            value: Value::Bool(false),
                        });
                    }
                }
                Reducer::Table => {
                    if let Acc::Array(xs) = &mut acc {
                        xs.push(y.value);
                    }
                }
                Reducer::RunningSum => {
                    if let Acc::Array(xs) = &mut acc {
                        let prev = xs.last()?;
                        let next = scalar::binary(Binary::Add, prev, &y.value, &y.ty)?;
                        xs.push(scalar::numeric(next));
                    }
                }
                Reducer::Sum => {
                    if let Acc::Scalar(slot) = &mut acc {
                        let cur = slot.as_ref()?;
                        let next = scalar::binary(Binary::Add, &cur.value, &y.value, &out_ty)?;
                        *slot = Some(Constant {
                            ty: out_ty.clone(),
                            value: scalar::numeric(next),
                        });
                    }
                }
                Reducer::Min | Reducer::Max => {
                    let bin = if op == Reducer::Min {
                        Binary::Min
                    } else {
                        Binary::Max
                    };
                    if let Acc::Scalar(slot) = &mut acc {
                        match slot {
                            None => *slot = Some(y),
                            Some(cur) => {
                                let next = scalar::binary(bin, &cur.value, &y.value, &out_ty)?;
                                *slot = Some(Constant {
                                    ty: out_ty.clone(),
                                    value: scalar::numeric(next),
                                });
                            }
                        }
                    }
                }
            }
        }

        if steps > MAX_ITERATIONS && !short_circuited {
            return None;
        }

        match acc {
            Acc::Array(xs) => Some(Constant {
                ty: out_ty,
                value: Value::Array(xs.into()),
            }),
            Acc::Scalar(Some(v)) => Some(v),
            Acc::Scalar(None) => {
                if has_default {
                    self.eval(default)
                } else {
                    Some(Constant {
                        ty: out_ty,
                        value: scalar::numeric(scalar::reduce_identity(op, &body_ty)?),
                    })
                }
            }
        }
    }
}
