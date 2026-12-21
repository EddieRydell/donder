mod import;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::{
    Action, Binder, ClipId, Clock, Domain, Edge, EnumId, ExprId, Length, Literal, Op, Pixel,
    ResourceId, ResourceKind, Show, TargetId, Term, Type,
};
use donder_values::{Kind, Tick};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    ForeignId,
    OpenTerm,
    DuplicateBinder,
    InvalidType,
    BadArguments,
    Projection,
    InfiniteIteration,
    HigherOrderState,
    InvalidClock,
    InvalidText,
    InvalidGeometry,
    InvalidResource,
    InvalidRoute,
    InvalidTransition,
    DuplicateClip,
    InvalidRoot,
}

struct Node {
    term: Term<ExprId>,
    ty: Type,
    free: BTreeSet<Binder>,
}

#[derive(Default)]
struct Arena {
    owner: usize,
    nodes: Vec<Node>,
    binders: Vec<Type>,
    enums: Vec<Vec<Vec<Type>>>,
    resources: Vec<crate::Resource>,
    pixels: Vec<Pixel>,
    outputs_only: bool,
    targets: Vec<Vec<Vec<usize>>>,
}

pub struct Definitions {
    arena: Arena,
    roots: Vec<ExprId>,
}

pub struct Program {
    definitions: Definitions,
}

impl Program {
    pub fn root(&self) -> ExprId {
        self.definitions.roots[0]
    }
    pub fn definitions(&self) -> &Definitions {
        &self.definitions
    }
}

impl Definitions {
    /// Whether every original layout pixel is an observable show output.
    pub fn logical_preview(&self) -> bool {
        !self.arena.outputs_only
    }
    pub fn roots(&self) -> &[ExprId] {
        &self.roots
    }
    pub fn term(&self, id: ExprId) -> Option<&Term<ExprId>> {
        self.arena.node(id).ok().map(|n| &n.term)
    }
    pub fn ty(&self, id: ExprId) -> Option<&Type> {
        self.arena.node(id).ok().map(|n| &n.ty)
    }
    pub fn asset(&self, id: ResourceId) -> Option<&crate::Resource> {
        self.arena.local(id.owner).ok()?;
        self.arena.resources.get(id.index)
    }
    pub fn audio(&self) -> impl Iterator<Item = &crate::Audio> {
        self.arena.resources.iter().filter_map(|r| {
            if let crate::Resource::Audio(a) = r {
                Some(a)
            } else {
                None
            }
        })
    }
    pub fn pixels(&self) -> &[Pixel] {
        &self.arena.pixels
    }
    pub fn variants(&self, id: EnumId) -> Option<&[Vec<Type>]> {
        if id.owner != self.arena.owner {
            return None;
        }
        self.arena.enums.get(id.index).map(Vec::as_slice)
    }
    pub fn target(&self, id: TargetId) -> Option<&[Vec<usize>]> {
        if id.owner != self.arena.owner {
            return None;
        }
        self.arena.targets.get(id.index).map(Vec::as_slice)
    }
}

pub struct Builder {
    arena: Arena,
    bound: BTreeSet<Binder>,
    clips: Vec<Option<ExprId>>,
}

impl Arena {
    fn local(&self, owner: usize) -> Result<(), Error> {
        if self.owner == owner {
            Ok(())
        } else {
            Err(Error::ForeignId)
        }
    }
    fn node(&self, id: ExprId) -> Result<&Node, Error> {
        self.local(id.owner)?;
        self.nodes.get(id.index).ok_or(Error::ForeignId)
    }
    fn binder(&self, id: Binder) -> Result<&Type, Error> {
        self.local(id.owner)?;
        self.binders.get(id.index).ok_or(Error::ForeignId)
    }
    fn domain(&self, d: &Domain) -> Result<(), Error> {
        match d {
            Domain::Target(id) => self.local(id.owner),
            Domain::Product(a, b) => {
                self.domain(a)?;
                self.domain(b)
            }
            _ => Ok(()),
        }
    }
    // Enum payload types only refer to previously admitted declarations.
    // A function may compute an update but cannot be carried to the next step.
    fn first_order(&self, t: &Type) -> bool {
        match t {
            Type::Function(..) => false,
            Type::Field(_, item) | Type::Opt(item) => self.first_order(item),
            Type::Product(fields) => fields.iter().all(|item| self.first_order(item)),
            Type::Enum(id) => self.enums[id.index]
                .iter()
                .flatten()
                .all(|item| self.first_order(item)),
            Type::Unit
            | Type::Text
            | Type::Scalar(_)
            | Type::Query
            | Type::Pixel
            | Type::Resource(_)
            | Type::Clip
            | Type::Show => true,
        }
    }

    fn valid(&self, t: &Type) -> Result<(), Error> {
        match t {
            Type::Enum(id) => self.local(id.owner),
            Type::Field(d, a) => {
                self.domain(d)?;
                self.valid(a)
            }
            Type::Opt(a) => self.valid(a),
            Type::Product(items) => items.iter().try_for_each(|a| self.valid(a)),
            Type::Function(a, b) => {
                self.valid(a)?;
                self.valid(b)
            }
            Type::Show => Err(Error::InvalidType),
            _ => Ok(()),
        }
    }
}

static NEXT_OWNER: AtomicUsize = AtomicUsize::new(1);

fn fresh_owner() -> usize {
    NEXT_OWNER
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .expect("arena identities exhausted")
}

impl Builder {
    pub fn new(pixels: Vec<Pixel>) -> Result<Self, Error> {
        let mut lengths = BTreeMap::new();
        for p in &pixels {
            let next = lengths.entry(p.fixture).or_insert(0u32);
            if *next != p.local || p.position.iter().any(|n| n.get().is_none()) {
                return Err(Error::InvalidGeometry);
            }
            *next = next.checked_add(1).ok_or(Error::InvalidGeometry)?;
        }
        let owner = fresh_owner();
        Ok(Self {
            arena: Arena {
                owner,
                pixels,
                ..Arena::default()
            },
            bound: BTreeSet::new(),
            clips: vec![],
        })
    }

    /// Keep the original observation domain, making only routed outputs observable.
    pub fn select_outputs(&mut self) {
        self.arena.outputs_only = true;
    }
    pub fn target(&mut self, members: Vec<Vec<usize>>) -> Result<TargetId, Error> {
        let mut seen = BTreeSet::new();
        for &index in members.iter().flatten() {
            if index >= self.arena.pixels.len() || !seen.insert(index) {
                return Err(Error::InvalidGeometry);
            }
        }
        let id = TargetId {
            owner: self.arena.owner,
            index: self.arena.targets.len(),
        };
        self.arena.targets.push(members);
        Ok(id)
    }

    pub fn clip_id(&mut self) -> ClipId {
        let id = ClipId {
            owner: self.arena.owner,
            index: self.clips.len(),
        };
        self.clips.push(None);
        id
    }

    pub fn resource(&mut self, kind: ResourceKind) -> ResourceId {
        self.add_resource(crate::Resource::empty(kind))
    }

    pub fn asset(&mut self, resource: crate::Resource) -> Result<ResourceId, Error> {
        if !resource.valid()
            || matches!(&resource,crate::Resource::Audio(a) if self.arena.resources.iter().any(|r|matches!(r,crate::Resource::Audio(b) if a.analysis==b.analysis)))
        {
            return Err(Error::InvalidResource);
        }
        Ok(self.add_resource(resource))
    }
    fn add_resource(&mut self, resource: crate::Resource) -> ResourceId {
        let id = ResourceId {
            owner: self.arena.owner,
            index: self.arena.resources.len(),
        };
        self.arena.resources.push(resource);
        id
    }

    pub fn variants(&self, id: EnumId) -> Result<&[Vec<Type>], Error> {
        self.arena.local(id.owner)?;
        Ok(&self.arena.enums[id.index])
    }
    pub fn enumeration(&mut self, variants: Vec<Vec<Type>>) -> Result<EnumId, Error> {
        if variants.is_empty() {
            return Err(Error::InvalidType);
        }
        for t in variants.iter().flatten() {
            self.arena.valid(t)?;
        }
        let id = EnumId {
            owner: self.arena.owner,
            index: self.arena.enums.len(),
        };
        self.arena.enums.push(variants);
        Ok(id)
    }

    pub fn binder(&mut self, t: Type) -> Result<Binder, Error> {
        self.arena.valid(&t)?;
        let id = Binder {
            owner: self.arena.owner,
            index: self.arena.binders.len(),
        };
        self.arena.binders.push(t);
        Ok(id)
    }

    pub fn term(&self, id: ExprId) -> Result<&Term<ExprId>, Error> {
        Ok(&self.arena.node(id)?.term)
    }

    pub fn ty(&self, id: ExprId) -> Result<&Type, Error> {
        Ok(&self.arena.node(id)?.ty)
    }

    pub fn add(&mut self, op: Op, args: impl Into<Box<[ExprId]>>) -> Result<ExprId, Error> {
        let children = args.into();
        let mut args = Vec::with_capacity(children.len());
        let mut free = BTreeSet::new();
        let mut body = BTreeSet::<Binder>::new();
        for (i, &id) in children.iter().enumerate() {
            let node = self.arena.node(id)?;
            if node.ty == Type::Show {
                return Err(Error::InvalidRoot);
            }
            args.push(node.ty.clone());
            if i + 1 == children.len() {
                body.extend(&node.free)
            } else {
                free.extend(&node.free)
            }
        }
        let ty = self.infer(&op, &args)?;
        let mut bound = BTreeSet::new();
        if let Op::Var(x) = op {
            free.insert(x);
        }
        op.each_binder(|x| {
            self.arena.binder(*x)?;
            if free.contains(x) || self.bound.contains(x) || !bound.insert(*x) {
                return Err(Error::DuplicateBinder);
            }
            body.remove(x);
            Ok(*x)
        })?;
        free.extend(body);
        let id = ExprId {
            owner: self.arena.owner,
            index: self.arena.nodes.len(),
        };
        if let Op::Clip(clip, ..) = op {
            if self.clips[clip.index].is_some() {
                return Err(Error::DuplicateClip);
            }
            self.clips[clip.index] = Some(id);
        }
        self.bound.extend(bound);
        self.arena.nodes.push(Node {
            term: Term { op, children },
            ty,
            free,
        });
        Ok(id)
    }

    fn infer(&self, op: &Op, args: &[Type]) -> Result<Type, Error> {
        use Type::{Field, Function, Opt, Product, Scalar as S};
        let arena = &self.arena;
        let bad = Error::BadArguments;
        match (op, args) {
            (Op::Var(x), []) => Ok(arena.binder(*x)?.clone()),
            (Op::Literal(l), []) => Ok(match l {
                Literal::Unit => Type::Unit,
                Literal::Scalar(v) => S(v.kind()),
                Literal::Text(s) if s.chars().count() <= donder_values::TEXT_LIMIT => Type::Text,
                Literal::Text(_) => return Err(Error::InvalidText),
                Literal::Resource(id) => {
                    arena.local(id.owner)?;
                    Type::Resource(arena.resources[id.index].kind())
                }
            }),
            (Op::Observe(k), types) => k.result(types).ok_or(bad),
            (Op::Prim(p), types) => {
                let kinds: Result<Vec<_>, _> = types
                    .iter()
                    .map(|t| if let S(k) = t { Ok(*k) } else { Err(bad) })
                    .collect();
                p.result(&kinds?).map(S).ok_or(bad)
            }
            (Op::Variant(id, tag), fields) => {
                arena.local(id.owner)?;
                if arena.enums[id.index].get(*tag).map(Vec::as_slice) != Some(fields) {
                    return Err(bad);
                }
                Ok(Type::Enum(*id))
            }
            (Op::Payload(tag), [Type::Enum(id)]) => {
                let fields = arena.enums[id.index].get(*tag).ok_or(Error::Projection)?;
                Ok(Opt(Box::new(Product(fields.clone()))))
            }
            (Op::If, [S(Kind::Bool), a, b]) if a == b => Ok(a.clone()),
            (Op::Tuple, items) => Ok(Product(items.to_vec())),
            (Op::Project(i), [Product(ts)]) => ts.get(*i).cloned().ok_or(Error::Projection),
            (Op::Lambda(x), [t]) => Ok(Function(
                Box::new(arena.binder(*x)?.clone()),
                Box::new(t.clone()),
            )),
            (Op::Apply, [Function(a, b), arg]) if **a == *arg => Ok(*b.clone()),
            (Op::Let(x), [a, b]) if arena.binder(*x)? == a => Ok(b.clone()),
            (Op::Tabulate(d, i), [bounds @ .., t]) => {
                self.check_domain(d, *i, bounds)?;
                Ok(Field(d.clone(), Box::new(t.clone())))
            }
            (Op::At, [t, S(Kind::Int)]) if *t == Type::signal() => Ok(S(Kind::Color)),
            (Op::At, [Field(d, a), j])
                if *j == d.index_type() && (*d == Domain::Queries || *d == Domain::signal()) =>
            {
                Ok(*a.clone())
            }
            (Op::At, [Field(d, a), j, empty])
                if *j == d.index_type()
                    && **a == *empty
                    && *d != Domain::Queries
                    && *d != Domain::signal() =>
            {
                Ok(*a.clone())
            }
            (Op::Fold(d, a, i) | Op::Scan(d, a, i), [bounds @ .., seed, step]) => {
                self.check_domain(d, *i, bounds)?;
                if !d.finite() {
                    return Err(Error::InfiniteIteration);
                }
                if !arena.first_order(seed) {
                    return Err(Error::HigherOrderState);
                }
                if step != seed || arena.binder(*a)? != seed {
                    return Err(bad);
                }
                if matches!(op, Op::Fold(..)) {
                    Ok(seed.clone())
                } else {
                    Ok(Field(Domain::Range, Box::new(seed.clone())))
                }
            }
            (Op::Skip(t), []) => {
                arena.valid(t)?;
                Ok(Opt(Box::new(t.clone())))
            }
            (Op::Keep, [t]) => Ok(Opt(Box::new(t.clone()))),
            (Op::CaseOpt(x), [Opt(t), a, b]) if a == b && arena.binder(*x)? == t.as_ref() => {
                Ok(a.clone())
            }
            (Op::Clip(id, g, _, clock), [t]) if *t == Type::signal() => {
                arena.local(id.owner)?;
                arena.local(g.owner)?;
                if let Clock::Timed { start, duration } = clock
                    && (duration.0 == 0 || start.checked_add(*duration).is_none())
                {
                    return Err(Error::InvalidClock);
                }
                Ok(Type::Clip)
            }
            (Op::Layer, [S(Kind::Bool), clips @ ..]) if clips.iter().all(|t| *t == Type::Clip) => {
                Ok(Type::signal())
            }
            (Op::Mix, signals) if signals.iter().all(|t| *t == Type::signal()) => {
                Ok(Type::signal())
            }
            (Op::Show(show), [output, rest @ ..])
                if *output == Type::signal()
                    && rest
                        .iter()
                        .all(|t| *t == Type::Clip || *t == Type::signal()) =>
            {
                self.check_show(show)?;
                Ok(Type::Show)
            }
            _ => Err(bad),
        }
    }

    fn check_domain(&self, d: &Domain, i: Binder, bounds: &[Type]) -> Result<(), Error> {
        self.arena.domain(d)?;
        if *self.arena.binder(i)? != d.index_type()
            || bounds.len() != d.bounds()
            || bounds.iter().any(|t| *t != Type::Scalar(Kind::Int))
        {
            return Err(Error::BadArguments);
        }
        Ok(())
    }

    fn check_show(&self, s: &Show) -> Result<(), Error> {
        if s.duration.0 == 0 || s.duration.frame(s.rate).is_none_or(|n| n > i32::MAX as u32) {
            return Err(Error::InvalidClock);
        }
        for r in &s.routes {
            let len = s.outputs.get(r.output).ok_or(Error::InvalidRoute)?;
            if !r.encoding.valid()
                || r.gamma.get().is_none_or(|g| g <= 0.)
                || r.brightness.get().is_none_or(|b| !(0.0..=1.0).contains(&b))
                || r.offset > *len
                || r.pixels.len() > (*len - r.offset) / r.encoding.width()
                || r.pixels.iter().any(|&i| i >= self.arena.pixels.len())
            {
                return Err(Error::InvalidRoute);
            }
        }
        let bad = Error::InvalidTransition;
        let mut modes = BTreeMap::new();
        let mut voice = |id: ClipId, d: Tick, play: bool| {
            self.arena.local(id.owner)?;
            let clip = self.clips[id.index].ok_or(bad)?;
            if !matches!(
                self.arena.node(clip)?.term.op,
                Op::Clip(_, _, _, Clock::Played)
            ) || d.0 == 0
                || modes.insert(id, play).is_some_and(|old| old != play)
            {
                return Err(bad);
            }
            Ok(())
        };
        // A repeating clip owns one voice and one initial clock.
        let mut initialized = BTreeSet::new();
        for &(id, d) in &s.always {
            if !initialized.insert(id) {
                return Err(bad);
            }
            voice(id, d, false)?;
        }
        for transition in &s.transitions {
            for &action in &transition.actions {
                if transition.edge == Edge::Move && !matches!(action, Action::Set(..)) {
                    return Err(bad);
                }
                match action {
                    Action::Play(id, 1..=16, length) => {
                        let d = match length {
                            Length::Fixed(d) => d,
                            Length::Scaled {
                                shortest, longest, ..
                            } if longest >= shortest => shortest,
                            _ => return Err(bad),
                        };
                        voice(id, d, true)?;
                    }
                    Action::Start(id, d) | Action::Toggle(id, d) => voice(id, d, false)?,
                    Action::Stop(id) => {
                        self.arena.local(id.owner)?;
                        let clip = self.clips[id.index].ok_or(bad)?;
                        if !matches!(
                            self.arena.node(clip)?.term.op,
                            Op::Clip(_, _, _, Clock::Played)
                        ) {
                            return Err(bad);
                        }
                    }
                    Action::Mark(id) => {
                        self.arena.local(id.owner)?;
                        if !matches!(self.arena.resources[id.index], crate::Resource::LiveMarks) {
                            return Err(bad);
                        }
                    }
                    Action::Set(_, lo, hi) if lo.get().is_some() && hi.get().is_some() => {}
                    _ => return Err(bad),
                }
            }
        }
        Ok(())
    }

    pub fn finish(self, root: ExprId) -> Result<Program, Error> {
        if *self.ty(root)? != Type::Show {
            return Err(Error::InvalidRoot);
        }
        let mut seen = BTreeSet::new();
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            if seen.insert(id) {
                pending.extend(&self.arena.node(id)?.term.children);
            }
        }
        if self
            .clips
            .iter()
            .any(|id| id.is_none_or(|i| !seen.contains(&i)))
        {
            return Err(Error::InvalidRoot);
        }
        Ok(Program {
            definitions: self.definitions(vec![root])?,
        })
    }

    pub fn definitions(self, roots: Vec<ExprId>) -> Result<Definitions, Error> {
        for &id in &roots {
            if !self.arena.node(id)?.free.is_empty() {
                return Err(Error::OpenTerm);
            }
        }
        Ok(Definitions {
            arena: self.arena,
            roots,
        })
    }
}

impl Op {
    /// Alpha-renaming for a copied term in another term graph. The fresh
    /// binders cannot be confused with identifiers in any checked arena.
    pub fn freshen(&self) -> (Self, Vec<(Binder, Binder)>) {
        let mut renamed = Vec::new();
        let op = self
            .each_binder(|old| {
                let new = Binder {
                    owner: fresh_owner(),
                    index: old.index,
                };
                renamed.push((*old, new));
                Ok(new)
            })
            .expect("freshening is total");
        (op, renamed)
    }

    fn each_binder(
        &self,
        mut f: impl FnMut(&Binder) -> Result<Binder, Error>,
    ) -> Result<Self, Error> {
        Ok(match self {
            Self::Let(x) => Self::Let(f(x)?),
            Self::Lambda(x) => Self::Lambda(f(x)?),
            Self::CaseOpt(x) => Self::CaseOpt(f(x)?),
            Self::Tabulate(d, i) => Self::Tabulate(d.clone(), f(i)?),
            Self::Fold(d, a, i) => Self::Fold(d.clone(), f(a)?, f(i)?),
            Self::Scan(d, a, i) => Self::Scan(d.clone(), f(a)?, f(i)?),
            _ => self.clone(),
        })
    }
}

type Substitutions = BTreeMap<(ExprId, Vec<(Binder, ExprId)>), ExprId>;
impl Builder {
    /// Simultaneous substitution. A replacement is returned verbatim, never
    /// visited under the other replacements or under a freshened binder.
    pub fn substitute(
        &mut self,
        root: ExprId,
        bindings: &[(Binder, ExprId)],
    ) -> Result<ExprId, Error> {
        let mut env = BTreeMap::new();
        for &(x, v) in bindings {
            if self.arena.binder(x)? != self.ty(v)? {
                return Err(Error::InvalidType);
            }
            if env.insert(x, v).is_some() {
                return Err(Error::DuplicateBinder);
            }
        }
        self.replace(root, &env, &mut BTreeMap::new())
    }

    fn replace(
        &mut self,
        id: ExprId,
        env: &BTreeMap<Binder, ExprId>,
        cache: &mut Substitutions,
    ) -> Result<ExprId, Error> {
        let node = self.arena.node(id)?;
        let relevant: Vec<_> = node
            .free
            .iter()
            .filter_map(|x| env.get(x).map(|v| (*x, *v)))
            .collect();
        if relevant.is_empty() {
            return Ok(id);
        }
        if let Op::Var(x) = node.term.op {
            return Ok(env[&x]);
        }
        let key = (id, relevant);
        if let Some(&result) = cache.get(&key) {
            return Ok(result);
        }
        let mut term = node.term.clone();
        let mut inner = env.clone();
        let op = term.op.each_binder(|x| {
            let y = self.binder(self.arena.binder(*x)?.clone())?;
            inner.insert(*x, self.add(Op::Var(y), [])?);
            Ok(y)
        })?;
        if let Some((last, prefix)) = term.children.split_last_mut() {
            for child in prefix {
                *child = self.replace(*child, env, cache)?;
            }
            *last = self.replace(*last, &inner, cache)?;
        }
        let result = self.add(op, term.children)?;
        cache.insert(key, result);
        Ok(result)
    }
}
