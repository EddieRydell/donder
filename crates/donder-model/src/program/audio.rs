//! Collect the fixed settings of audio observations in checked script bodies.
//! A helper can receive different settings at different call sites. Memoize
//! by closed root and the fixed parts of its argument pack, never by syntax.
use crate::{
    Definition, Problem, Project,
    data::{ClipContent, Declaration, Graph, Id, Link, MemberRef, Node, Params, Value},
};
use donder_ir::{Analysis, Binder, Definitions, ExprId, Literal, Observation, Op};
use donder_values::{Number, Scalar};
use std::collections::{BTreeMap, BTreeSet};

type Check<T> = Result<T, &'static str>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fixed {
    Scalar(Scalar),
    Pack(Vec<Fixed>),
    Dynamic,
}
impl Fixed {
    fn scalar(&self) -> Option<Scalar> {
        if let Self::Scalar(s) = self {
            Some(*s)
        } else {
            None
        }
    }
    fn number(&self) -> Check<Number> {
        match self.scalar() {
            Some(Scalar::Float(n)) if n.get().is_some() => Ok(n),
            _ => Err("Expected a fixed finite audio setting"),
        }
    }
    fn time(&self) -> Check<Number> {
        let n = self.number()?;
        if n.get().is_some_and(|x| x >= 0.) {
            Ok(n)
        } else {
            Err("Negative attack or decay")
        }
    }
}

#[derive(Default)]
pub(crate) struct Requests {
    contains: BTreeMap<ExprId, bool>,
    calls: BTreeMap<(ExprId, Fixed), Fixed>,
    settings: Vec<Analysis>,
}
impl Requests {
    fn has_audio(&mut self, ir: &Definitions, id: ExprId) -> Check<bool> {
        if let Some(&found) = self.contains.get(&id) {
            return Ok(found);
        }
        let t = ir.term(id).ok_or("Unknown audio expression")?;
        let mut found = matches!(
            t.op,
            Op::Observe(Observation::AudioLevel | Observation::AudioBand | Observation::AudioWave)
        );
        for child in &t.children {
            if found {
                break;
            }
            found = self.has_audio(ir, *child)?;
        }
        self.contains.insert(id, found);
        Ok(found)
    }
    pub(crate) fn include(&mut self, def: &Definition, params: &Params) -> Check<()> {
        let ir = &def.library.ir;
        let root = *ir.roots().get(def.root).ok_or("Unknown script root")?;
        if !self.has_audio(ir, root)? {
            return Ok(());
        }
        let values = def
            .parameters
            .iter()
            .map(|p| {
                match params
                    .iter()
                    .find(|(name, _)| name == &p.name)
                    .map(|(_, v)| v)
                    .or(p.default.as_ref())
                {
                    Some(Value::Integer(i)) => Fixed::Scalar(Scalar::Int(*i)),
                    Some(Value::Float(x)) => Fixed::Scalar(Scalar::Float(Number::new(*x))),
                    _ => Fixed::Dynamic,
                }
            })
            .collect();
        self.call(ir, root, Fixed::Pack(values))?;
        Ok(())
    }
    fn call(&mut self, ir: &Definitions, id: ExprId, args: Fixed) -> Check<Fixed> {
        let key = (id, args);
        if let Some(result) = self.calls.get(&key) {
            return Ok(result.clone());
        }
        let t = ir.term(id).ok_or("Unknown helper")?;
        let Op::Lambda(binder) = t.op else {
            return Err("Expected a closed script function");
        };
        let mut scope = Scope {
            ir,
            bindings: BTreeMap::from([(binder, key.1.clone())]),
            memo: BTreeMap::new(),
            requests: self,
        };
        let result = scope.read(t.children[0])?;
        self.calls.insert(key, result.clone());
        Ok(result)
    }
    fn observe(&mut self, op: Observation, args: &[Fixed]) -> Check<()> {
        let analysis = match op {
            Observation::AudioWave => Analysis::Wave,
            Observation::AudioLevel => {
                let low = args[1].number()?;
                let high = args[2].number()?;
                if high.get() <= low.get() {
                    return Err("Expected an increasing audio frequency interval");
                }
                Analysis::Level {
                    low,
                    high,
                    attack: args[3].time()?,
                    decay: args[4].time()?,
                }
            }
            Observation::AudioBand => {
                let Some(Scalar::Int(count @ 1..=128)) = args[1].scalar() else {
                    return Err("Expected 1 to 128 fixed bands");
                };
                Analysis::Bands {
                    count: count as u8,
                    attack: args[3].time()?,
                    decay: args[4].time()?,
                }
            }
            _ => return Ok(()),
        };
        if !self.settings.contains(&analysis) {
            self.settings.push(analysis)
        }
        Ok(())
    }
}

struct Scope<'a> {
    ir: &'a Definitions,
    bindings: BTreeMap<Binder, Fixed>,
    memo: BTreeMap<ExprId, Fixed>,
    requests: &'a mut Requests,
}
impl Scope<'_> {
    fn read(&mut self, id: ExprId) -> Check<Fixed> {
        if let Some(v) = self.memo.get(&id) {
            return Ok(v.clone());
        }
        let term = self.ir.term(id).ok_or("Unknown script term")?;
        let value = match term.op {
            Op::Literal(Literal::Scalar(x)) => Fixed::Scalar(x),
            Op::Var(b) => self.bindings.get(&b).cloned().unwrap_or(Fixed::Dynamic),
            Op::Let(b) => {
                // Strict RHSs can request audio even when their value is unused.
                // Checked IR assigns a distinct binder to each shadowing let.
                let rhs = self.read(term.children[0])?;
                self.bindings.insert(b, rhs);
                let body = self.read(term.children[1]);
                self.bindings.remove(&b);
                body?
            }
            Op::Lambda(_) => Fixed::Dynamic,
            Op::Apply => {
                let args = self.read(term.children[1])?;
                self.requests.call(self.ir, term.children[0], args)?
            }
            _ => {
                let args = term
                    .children
                    .iter()
                    .map(|&arg| self.read(arg))
                    .collect::<Check<Vec<_>>>()?;
                match term.op {
                    Op::Observe(op) => {
                        self.requests.observe(op, &args)?;
                        Fixed::Dynamic
                    }
                    Op::Tuple => Fixed::Pack(args),
                    Op::Project(i) => match &args[0] {
                        Fixed::Pack(parts) => parts.get(i).cloned().unwrap_or(Fixed::Dynamic),
                        _ => Fixed::Dynamic,
                    },
                    Op::Prim(p) => args
                        .iter()
                        .map(Fixed::scalar)
                        .collect::<Option<Vec<_>>>()
                        .and_then(|xs| p.apply(&xs))
                        .map_or(Fixed::Dynamic, Fixed::Scalar),
                    _ => Fixed::Dynamic,
                }
            }
        };
        self.memo.insert(id, value.clone());
        Ok(value)
    }
}

fn operators(graph: &Graph) -> BTreeSet<&str> {
    let mut pending = vec![None];
    let mut seen = BTreeSet::new();
    while let Some(destination) = pending.pop() {
        for edge in &graph.edges {
            let target = match &edge.to.member {
                Some(MemberRef::Root) => None,
                Some(MemberRef::Port(name, _)) => Some(name.as_str()),
                _ => continue,
            };
            if destination == target
                && let Some(MemberRef::Name(name)) = &edge.from.member
                && seen.insert(name.as_str())
            {
                pending.push(Some(name.as_str()))
            }
        }
    }
    seen
}

pub(super) fn requests(project: &Project, show: Id) -> Result<Vec<Analysis>, Problem> {
    let sequence = match project.get(show)? {
        Declaration::Sequence(s) if s.audio.is_some() => s,
        Declaration::Sequence(_) | Declaration::Console(_) => return Ok(vec![]),
        _ => return Err(Problem::new(show, "Expected a sequence or console")),
    };
    let mut bank = Requests::default();
    let mut include = |link: &Link, params: &Params, operator| {
        let def = project.definition(link, operator)?;
        bank.include(def, params).map_err(|e| Problem::new(show, e))
    };
    // Isolated clip queries are available even on disconnected layers.
    for clip in &sequence.clips {
        if let ClipContent::Effect { effect, params, .. } = &clip.content {
            include(effect, params, false)?
        }
    }
    let active = operators(&sequence.graph);
    for node in &sequence.graph.nodes {
        if let Node::OperatorNode {
            name,
            operator,
            params,
            ..
        } = node
            && active.contains(name.0.as_str())
        {
            include(operator, params, true)?
        }
    }
    Ok(bank.settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use donder_ir::{Builder, Type};
    use donder_values::{Kind, Primitive};

    #[test]
    fn nested_helper_settings_depend_on_their_own_argument_pack() {
        let mut b = Builder::new(vec![]).unwrap();
        let binder = b
            .binder(Type::Product(vec![Type::Scalar(Kind::Float)]))
            .unwrap();
        let var = b.add(Op::Var(binder), []).unwrap();
        let argument = b.add(Op::Project(0), [var]).unwrap();
        let decay = b.add(Op::Prim(Primitive::Neg), [argument]).unwrap();
        let time = b.add(Op::Observe(Observation::Time), []).unwrap();
        let low = b
            .add(
                Op::Literal(Literal::Scalar(Scalar::Float(Number::ZERO))),
                [],
            )
            .unwrap();
        let high = b
            .add(
                Op::Literal(Literal::Scalar(Scalar::Float(Number::new(200.)))),
                [],
            )
            .unwrap();
        let level = b
            .add(
                Op::Observe(Observation::AudioLevel),
                [time, low, high, low, decay],
            )
            .unwrap();
        let helper = b.add(Op::Lambda(binder), [level]).unwrap();

        let binder = b
            .binder(Type::Product(vec![Type::Scalar(Kind::Float)]))
            .unwrap();
        let arg = b.add(Op::Var(binder), []).unwrap();
        let call = b.add(Op::Apply, [helper, arg]).unwrap();
        let wrapper = b.add(Op::Lambda(binder), [call]).unwrap();
        let ir = b.definitions(vec![wrapper]).unwrap();
        let mut bank = Requests::default();
        let pack = |v| Fixed::Pack(vec![Fixed::Scalar(Scalar::Float(Number::new(v)))]);
        for x in [-0.1, -0.2, -0.1] {
            bank.call(&ir, wrapper, pack(x)).unwrap();
        }
        let level = |decay| Analysis::Level {
            low: Number::ZERO,
            high: Number::new(200.),
            attack: Number::ZERO,
            decay: Number::new(decay),
        };
        assert_eq!(bank.settings, [level(0.1), level(0.2)]);
        assert!(bank.call(&ir, wrapper, pack(0.1)).is_err());
        assert!(
            bank.call(&ir, wrapper, Fixed::Pack(vec![Fixed::Dynamic]))
                .is_err()
        );
    }
    #[test]
    fn strict_lets_collect_both_audio_requests_through_local_aliases() {
        let mut b = Builder::new(vec![]).unwrap();
        let params = b
            .binder(Type::Product(vec![
                Type::Scalar(Kind::Float),
                Type::Scalar(Kind::Int),
            ]))
            .unwrap();
        let args = b.add(Op::Var(params), []).unwrap();
        let high = b.add(Op::Project(0), [args]).unwrap();
        let count = b.add(Op::Project(1), [args]).unwrap();
        let time = b.add(Op::Observe(Observation::Time), []).unwrap();
        let index = b
            .add(Op::Literal(Literal::Scalar(Scalar::Int(0))), [])
            .unwrap();
        let zero = b
            .add(
                Op::Literal(Literal::Scalar(Scalar::Float(Number::ZERO))),
                [],
            )
            .unwrap();
        let low = b
            .add(
                Op::Literal(Literal::Scalar(Scalar::Float(Number::new(20.)))),
                [],
            )
            .unwrap();

        let alias = |b: &mut Builder, rhs| {
            let binder = b.binder(b.ty(rhs).unwrap().clone()).unwrap();
            (binder, b.add(Op::Var(binder), []).unwrap())
        };
        let (low_name, local_low) = alias(&mut b, low);
        let pair = b.add(Op::Tuple, [local_low, high]).unwrap();
        let (pair_name, local_pair) = alias(&mut b, pair);
        let lo = b.add(Op::Project(0), [local_pair]).unwrap();
        let hi = b.add(Op::Project(1), [local_pair]).unwrap();
        let level = b
            .add(
                Op::Observe(Observation::AudioLevel),
                [time, lo, hi, zero, zero],
            )
            .unwrap();
        let unused = b.binder(Type::Scalar(Kind::Float)).unwrap();
        let (count_name, local_count) = alias(&mut b, count);
        let mut body = b
            .add(
                Op::Observe(Observation::AudioBand),
                [index, local_count, time, zero, zero],
            )
            .unwrap();
        for (name, rhs) in [
            (count_name, count),
            (unused, level),
            (pair_name, pair),
            (low_name, low),
        ] {
            body = b.add(Op::Let(name), [rhs, body]).unwrap();
        }
        let helper = b.add(Op::Lambda(params), [body]).unwrap();
        let ir = b.definitions(vec![helper]).unwrap();
        let mut bank = Requests::default();
        let high = Fixed::Scalar(Scalar::Float(Number::new(100.)));
        let count = Fixed::Scalar(Scalar::Int(8));
        bank.call(&ir, helper, Fixed::Pack(vec![high.clone(), count.clone()]))
            .unwrap();
        assert_eq!(
            bank.settings,
            [
                Analysis::Level {
                    low: Number::new(20.),
                    high: Number::new(100.),
                    attack: Number::ZERO,
                    decay: Number::ZERO
                },
                Analysis::Bands {
                    count: 8,
                    attack: Number::ZERO,
                    decay: Number::ZERO
                },
            ]
        );
        for args in [vec![Fixed::Dynamic, count], vec![high, Fixed::Dynamic]] {
            assert!(bank.call(&ir, helper, Fixed::Pack(args)).is_err());
        }
    }

    #[test]
    fn frequency_bands_exclude_dynamic_time_and_index() {
        let mut bank = Requests::default();
        let time = Fixed::Scalar(Scalar::Float(Number::ZERO));
        for count in [1, 128, 129, 0] {
            let args = [
                Fixed::Dynamic,
                Fixed::Scalar(Scalar::Int(count)),
                Fixed::Dynamic,
                time.clone(),
                time.clone(),
            ];
            assert_eq!(
                bank.observe(Observation::AudioBand, &args).is_ok(),
                (1..=128).contains(&count)
            );
        }
        assert_eq!(bank.settings.len(), 2);
    }
}
