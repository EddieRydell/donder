//! Single-shot constant/frame evaluator directly over [`super::TermStore`].
use super::TermStore;
use crate::optimize::data;
use donder_esat::{
    engine::{
        Term, TermEnode, compose_env, compose_shape_env, expand_term_list_readonly, lookup_env,
    },
    runtime::{Applied, Slot},
};
use donder_language::{
    ir::{Binary, Constant, Domain, Reducer, Ternary, Unary},
    sampling::clamp_array_index,
    scalar,
    values::{Type, Value},
};
use std::collections::HashMap;

const MAX_ITERATIONS: i64 = 32_768;

pub(crate) struct TheoryEvaluator<'a> {
    store: &'a TermStore,
    frame: &'a [Constant],
    binders: Vec<(Slot, Constant)>,
    cache: HashMap<Term, Option<Constant>>,
}

impl<'a> TheoryEvaluator<'a> {
    pub(crate) fn new(store: &'a TermStore, frame: &'a [Constant]) -> Self {
        Self {
            store,
            frame,
            binders: Vec::new(),
            cache: HashMap::new(),
        }
    }

    pub(crate) fn eval(&mut self, t: Applied<Term>) -> Option<Constant> {
        let ct = self.store.find_imm(t);
        let env: Vec<(Slot, Slot)> = self.store.theory.uf.slots.get(ct.map).to_vec();
        self.eval_in_env(ct.id, &env)
    }

    fn eval_in_env(&mut self, id: Term, env: &[(Slot, Slot)]) -> Option<Constant> {
        let root = self.store.theory.uf.term_.find_root_imm(id);
        let invariant = env.is_empty();
        if invariant && let Some(cached) = self.cache.get(&root) {
            return cached.clone();
        }
        let res = self.eval_uncached(root, env);
        if invariant {
            self.cache.insert(root, res.clone());
        }
        res
    }

    fn eval_child(&mut self, child: Applied<Term>, node_env: &[(Slot, Slot)]) -> Option<Constant> {
        let slots = &self.store.theory.uf.slots;
        let child_env = compose_env(slots, child.map, node_env);
        self.eval_in_env(child.id, &child_env)
    }

    fn eval_uncached(&mut self, root: Term, env: &[(Slot, Slot)]) -> Option<Constant> {
        let shape = self.store.shape_enode_by_root(root)?;
        let slots = &self.store.theory.uf.slots;
        let node_env = compose_shape_env(slots, shape.val_map, env);
        let out_ty = self.store.ty_of_root(root).clone();
        match shape.node {
            TermEnode::Const(d) => Some(self.store.interner.datum_value(d)),
            TermEnode::Param(e, slot) => {
                let pk = self.store.param_key(e, slot as u32);
                if pk.domain != Domain::PARAM {
                    return None;
                }
                self.frame.get(slot as usize).cloned()
            }
            TermEnode::Index(s, _, _, _, _) => {
                let outer = lookup_env(&node_env, s)?;
                for (bs, val) in self.binders.iter().rev() {
                    if *bs == outer {
                        return Some(val.clone());
                    }
                }
                None
            }
            TermEnode::Unary(op, a) => {
                let va = self.eval_child(a, &node_env)?;
                scalar::unary(Unary::from(op), &va.value).map(|x| Constant {
                    ty: out_ty,
                    value: scalar::numeric(x),
                })
            }
            TermEnode::Binary(op, a, b) => {
                let va = self.eval_child(a, &node_env)?;
                let vb = self.eval_child(b, &node_env)?;
                scalar::binary(Binary::from(op), &va.value, &vb.value, &out_ty).map(|x| Constant {
                    ty: out_ty,
                    value: scalar::numeric(x),
                })
            }
            TermEnode::Ternary(op, a, b, c) => {
                let va = self.eval_child(a, &node_env)?;
                let vb = self.eval_child(b, &node_env)?;
                let vc = self.eval_child(c, &node_env)?;
                scalar::ternary(Ternary::from(op), &va.value, &vb.value, &vc.value).map(|x| {
                    Constant {
                        ty: out_ty,
                        value: scalar::numeric(x),
                    }
                })
            }
            TermEnode::Quaternary(_, a, b, c, d) => {
                let va = self.eval_child(a, &node_env)?;
                let vb = self.eval_child(b, &node_env)?;
                let vc = self.eval_child(c, &node_env)?;
                let vd = self.eval_child(d, &node_env)?;
                data::sample(&va.value, &vb.value, &vc.value, &vd.value).map(|d| d.0)
            }
            TermEnode::Choose(cond, a, b) => {
                let vc = self.eval_child(cond, &node_env)?;
                if scalar::as_bool(&vc.value)? {
                    self.eval_child(a, &node_env)
                } else {
                    self.eval_child(b, &node_env)
                }
            }
            TermEnode::Switch(cond, xs) => {
                let vc = self.eval_child(cond, &node_env)?;
                let (Type::Enum(names), Value::Enum(name)) = (&vc.ty, &vc.value) else {
                    return None;
                };
                let idx = names.iter().position(|n| n == name)?;
                let elems =
                    expand_term_list_readonly(slots, &self.store.list_shapes, xs, &node_env);
                let (arm_id, arm_env) = elems.get(idx)?;
                self.eval_in_env(*arm_id, arm_env)
            }
            TermEnode::Pick(cond, xs) => {
                let vc = self.eval_child(cond, &node_env)?;
                let elems =
                    expand_term_list_readonly(slots, &self.store.list_shapes, xs, &node_env);
                if elems.is_empty() {
                    return None;
                }
                let idx = clamp_array_index(scalar::as_int(&vc.value)?, elems.len());
                let (arm_id, arm_env) = elems.get(idx)?;
                self.eval_in_env(*arm_id, arm_env)
            }
            TermEnode::Fold(op, s, j, body, filter, default) => {
                let j_root = self.store.theory.uf.term_.find_root_imm(j.id);
                let j_shape = self.store.shape_enode_by_root(j_root)?;
                let TermEnode::Index(_, start, end, _, _) = j_shape.node else {
                    return None;
                };
                let j_env = compose_env(slots, j.map, &node_env);
                let j_node_env = compose_shape_env(slots, j_shape.val_map, &j_env);
                let lo_c = self.eval_child(start, &j_node_env)?;
                let hi_c = self.eval_child(end, &j_node_env)?;
                let lo = i64::from(scalar::as_int(&lo_c.value)?);
                let hi = i64::from(scalar::as_int(&hi_c.value)?);
                let mut inner_env = node_env;
                let binder_slot = Slot(u32::MAX.saturating_sub(self.binders.len() as u32));
                if let Some(pos) = inner_env.iter().position(|&(k, _)| k == s) {
                    inner_env[pos] = (s, binder_slot);
                } else {
                    inner_env.push((s, binder_slot));
                    inner_env.sort_unstable_by_key(|&(k, _)| k);
                }
                self.eval_fold(
                    root,
                    Reducer::from(op),
                    binder_slot,
                    body,
                    filter,
                    default,
                    lo,
                    hi,
                    &inner_env,
                )
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_fold(
        &mut self,
        fold_root: Term,
        op: Reducer,
        binder_slot: Slot,
        body: Applied<Term>,
        filter: Applied<Term>,
        default: Applied<Term>,
        lo: i64,
        hi: i64,
        inner_env: &[(Slot, Slot)],
    ) -> Option<Constant> {
        let has_filter = !self.store.is_none_term(filter);
        let has_default = !self.store.is_none_term(default);
        let body_ty = self.store.ty_of_root(body.id).clone();
        let out_ty = self.store.ty_of_root(fold_root).clone();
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
                binder_slot,
                Constant {
                    ty: Type::Int,
                    value: Value::Int(iter_val as i32),
                },
            ));
            let step_result = (|| -> Result<Option<Constant>, ()> {
                if has_filter {
                    let keep = self.eval_child(filter, inner_env).ok_or(())?;
                    if !scalar::as_bool(&keep.value).ok_or(())? {
                        return Ok(None);
                    }
                }
                let y = self.eval_child(body, inner_env).ok_or(())?;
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
                    self.eval_child(default, inner_env)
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
