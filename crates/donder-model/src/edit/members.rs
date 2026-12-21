use super::*;

pub fn node(n: &Node) -> MemberRef {
    match n {
        Node::RootNode { .. } => MemberRef::Root,
        Node::OperatorNode { name, .. } => MemberRef::Name(name.0.clone()),
        Node::LayerNode { layer, .. } => MemberRef::Layer(layer.name().unwrap_or_default().into()),
    }
}
pub(super) fn fixture(i: &LayoutItem) -> &Name {
    let (LayoutItem::Fixture { name, .. } | LayoutItem::Group { name, .. }) = i;
    name
}
pub(super) fn control(i: &InputControl) -> &Name {
    let (InputControl::Button { name, .. } | InputControl::Axis { name, .. }) = i;
    name
}

impl Item {
    pub fn member(&self, index: usize) -> Member {
        match self {
            Item::Object(_) => Member::Object,
            Item::Route(_) => Member::Route(index),
            Item::Port(p) => Member::Port(p.name.clone()),
            Item::DonderPort(p) => Member::Port(p.name.clone()),
            Item::Control(c) => Member::Control(control(c).0.clone()),
            Item::Fixture(f) => Member::Fixture(fixture(f).0.clone()),
            Item::Shape(s) => Member::Shape(s.name.0.clone()),
            Item::Layer(l) => Member::Layer(l.name.0.clone()),
            Item::Clip(c) => Member::Clip(c.name.0.clone()),
            Item::Marks(m) => Member::Marks(m.name.0.clone()),
            Item::Mark(name, _) => Member::Mark(name.clone(), index),
            Item::Binding(name, _) => Member::Binding(name.clone(), index),
            Item::Node(n) => Member::Node(node(n)),
            Item::Edge(_) => Member::Edge(index),
            Item::Always(_) => Member::Always(index),
            Item::Event(_) => Member::Event(index),
            Item::Action(i, _) => Member::Action(*i, index),
        }
    }
    pub(super) fn rename(&mut self, s: &Site, new: &str) -> Result<(), Rejection> {
        let target = match self {
            Item::Port(Port { name, .. }) | Item::DonderPort(DonderPort { name, .. }) => name,
            Item::Control(InputControl::Button { name, .. } | InputControl::Axis { name, .. })
            | Item::Fixture(LayoutItem::Fixture { name, .. } | LayoutItem::Group { name, .. })
            | Item::Shape(Shape { name, .. })
            | Item::Layer(Layer { name, .. })
            | Item::Clip(Clip { name, .. })
            | Item::Marks(MarkCollection { name, .. })
            | Item::Node(Node::OperatorNode { name, .. }) => &mut name.0,
            _ => return Err(s.reject("Expected a named member")),
        };
        *target = new.into();
        Ok(())
    }
    pub(super) fn describe(&mut self, s: &Site, text: Option<String>) -> Result<(), Rejection> {
        let target = match self {
            Item::Object(d) => match d {
                Declaration::Project(x) => &mut x.description,
                Declaration::Controller(x) => &mut x.description,
                Declaration::InputDevice(x) => &mut x.description,
                Declaration::Layout(x) => &mut x.description,
                Declaration::FixtureDefinition(x) => &mut x.description,
                Declaration::Sequence(x) => &mut x.description,
                Declaration::Console(x) => &mut x.description,
                Declaration::Gradient(x) => &mut x.description,
                Declaration::Curve(x) => &mut x.description,
            },
            Item::Port(Port { description, .. })
            | Item::DonderPort(DonderPort { description, .. })
            | Item::Control(
                InputControl::Button { description, .. } | InputControl::Axis { description, .. },
            )
            | Item::Fixture(
                LayoutItem::Fixture { description, .. } | LayoutItem::Group { description, .. },
            )
            | Item::Layer(Layer { description, .. })
            | Item::Clip(Clip { description, .. })
            | Item::Marks(MarkCollection { description, .. }) => description,
            _ => return Err(s.reject("Member has no description")),
        };
        *target = text;
        Ok(())
    }
}

struct Show<'a> {
    layers: &'a mut Vec<Layer>,
    clips: &'a mut Vec<Arc<Clip>>,
    marks: &'a mut Vec<MarkCollection>,
    graph: &'a mut Graph,
}
impl Show<'_> {
    fn bindings(&mut self, name: &str) -> Option<&mut Vec<Bound>> {
        let c = self.clips.iter_mut().find(|c| c.name.0 == name)?;
        let ClipContent::Automation { bindings, .. } = &mut Arc::make_mut(c).content else {
            return None;
        };
        Some(bindings)
    }
}
fn show<'a>(d: &'a mut Declaration, s: &Site) -> Result<Show<'a>, Rejection> {
    match d {
        Declaration::Sequence(Sequence {
            layers,
            clips,
            marks,
            graph,
            ..
        })
        | Declaration::Console(Console {
            layers,
            clips,
            marks,
            graph,
            ..
        }) => Ok(Show {
            layers,
            clips,
            marks,
            graph,
        }),
        _ => Err(s.reject("Expected a sequence or console")),
    }
}
pub(super) fn object<'a>(p: &'a mut Project, s: &Site) -> Result<&'a mut Declaration, Rejection> {
    p.objects
        .get_mut(&s.owner)
        .map(Arc::make_mut)
        .ok_or_else(|| s.reject("Unknown or unloaded declaration"))
}
pub(super) fn reorder(p: &mut Project, s: &Site, index: usize) -> Result<(), Rejection> {
    if let Member::Clip(name) = &s.member {
        let clips = show(object(p, s)?, s)?.clips;
        let from = clips
            .iter()
            .position(|c| c.name.0 == *name)
            .ok_or_else(|| s.reject("Unknown clip"))?;
        if index >= clips.len() {
            return Err(s.reject("Clip index out of bounds"));
        }
        // Moving a shared clip changes only the order of the owning list.
        let clip = clips.remove(from);
        clips.insert(index, clip);
    } else {
        let (_, item) = extract(p, s, true)?;
        insert(p, s.owner, Some(index), item)?;
    }
    Ok(())
}
pub(super) fn extract(p: &mut Project, s: &Site, remove: bool) -> Result<(usize, Item), Rejection> {
    let bad = || s.reject("Unknown member");
    let d = object(p, s)?;
    fn at<T: Clone>(list: &mut Vec<T>, i: usize, remove: bool) -> Option<(usize, T)> {
        let v = list.get(i)?;
        Some((i, if remove { list.remove(i) } else { v.clone() }))
    }
    macro_rules! named {
        ($list:expr,$test:expr,$wrap:expr) => {{
            let list = &mut *$list;
            let i = list.iter().position($test).ok_or_else(bad)?;
            at(list, i, remove).map(|(i, v)| (i, ($wrap)(v)))
        }};
    }
    let result = match (&s.member, &mut *d) {
        (Member::Object, d) => Some((0, Item::Object(d.clone()))),
        (Member::Route(i), Declaration::Project(x)) => {
            at(&mut x.routes, *i, remove).map(|(i, r)| (i, Item::Route(r)))
        }
        (Member::Port(n), Declaration::Controller(c)) => match &mut c.protocol {
            Protocol::ArtNet { ports, .. } | Protocol::E131 { ports, .. } => {
                named!(ports, |p| &p.name == n, Item::Port)
            }
            Protocol::Donder { ports, .. } => named!(ports, |p| &p.name == n, Item::DonderPort),
        },
        (Member::Control(n), Declaration::InputDevice(x)) => {
            named!(&mut x.controls, |c| &control(c).0 == n, Item::Control)
        }
        (Member::Shape(n), Declaration::FixtureDefinition(x)) => {
            named!(&mut x.shapes, |s| &s.name.0 == n, Item::Shape)
        }
        (Member::Fixture(n), Declaration::Layout(x)) => {
            named!(&mut x.items, |x| &fixture(x).0 == n, Item::Fixture)
        }
        (Member::Always(i), Declaration::Console(x)) => {
            at(&mut x.always, *i, remove).map(|(i, a)| (i, Item::Always(a)))
        }
        (Member::Event(i), Declaration::Console(x)) => {
            at(&mut x.events, *i, remove).map(|(i, e)| (i, Item::Event(e)))
        }
        (Member::Action(e, i), Declaration::Console(x)) => at(
            &mut x.events.get_mut(*e).ok_or_else(bad)?.actions,
            *i,
            remove,
        )
        .map(|(i, a)| (i, Item::Action(*e, a))),
        (m, d) => {
            let mut show = show(d, s)?;
            match m {
                Member::Clip(n) => named!(show.clips, |c| &c.name.0 == n, |c| Item::Clip(
                    Arc::unwrap_or_clone(c)
                )),
                Member::Layer(n) => named!(show.layers, |l| &l.name.0 == n, Item::Layer),
                Member::Marks(n) => named!(show.marks, |m| &m.name.0 == n, Item::Marks),
                Member::Mark(n, i) => at(
                    &mut show
                        .marks
                        .iter_mut()
                        .find(|m| &m.name.0 == n)
                        .ok_or_else(bad)?
                        .times,
                    *i,
                    remove,
                )
                .map(|(i, m)| (i, Item::Mark(n.clone(), m))),
                Member::Binding(n, i) => at(show.bindings(n).ok_or_else(bad)?, *i, remove)
                    .map(|(i, b)| (i, Item::Binding(n.clone(), b))),
                Member::Node(key) => named!(&mut show.graph.nodes, |n| &node(n) == key, Item::Node),
                Member::Edge(i) => {
                    at(&mut show.graph.edges, *i, remove).map(|(i, e)| (i, Item::Edge(e)))
                }
                _ => None,
            }
        }
    };
    result.ok_or_else(bad)
}

pub(super) fn insert(
    p: &mut Project,
    owner: Id,
    index: Option<usize>,
    item: Item,
) -> Result<Site, Rejection> {
    let mut s = Site::member(owner, item.member(index.unwrap_or(0)));
    let bad = || s.reject("Member does not belong here");
    if let Item::Object(d) = item {
        if !p.names.contains_key(&owner)
            || p.objects.contains_key(&owner)
            || p.scripts.contains_key(&owner)
            || index.is_some()
        {
            return Err(s.reject("Expected a newly reserved declaration identity"));
        }
        p.objects.insert(owner, Arc::new(d));
        return Ok(s);
    }
    let d = object(p, &s)?;
    let index = match (d, item) {
        (Declaration::Project(x), Item::Route(v)) => add(&mut x.routes, index, v),
        (Declaration::Controller(c), Item::Port(v)) => {
            let (Protocol::ArtNet { ports, .. } | Protocol::E131 { ports, .. }) = &mut c.protocol
            else {
                return Err(bad());
            };
            add(ports, index, v)
        }
        (Declaration::Controller(c), Item::DonderPort(v)) => {
            let Protocol::Donder { ports, .. } = &mut c.protocol else {
                return Err(bad());
            };
            add(ports, index, v)
        }
        (Declaration::InputDevice(x), Item::Control(v)) => add(&mut x.controls, index, v),
        (Declaration::FixtureDefinition(x), Item::Shape(v)) => add(&mut x.shapes, index, v),
        (Declaration::Layout(x), Item::Fixture(v)) => add(&mut x.items, index, v),
        (Declaration::Console(x), Item::Event(v)) => add(&mut x.events, index, v),
        (Declaration::Console(x), Item::Always(v)) => add(&mut x.always, index, v),
        (Declaration::Console(x), Item::Action(i, v)) => {
            add(&mut x.events.get_mut(i).ok_or_else(bad)?.actions, index, v)
        }
        (d, v) => {
            let mut show = show(d, &s)?;
            match v {
                Item::Layer(v) => add(show.layers, index, v),
                Item::Clip(v) => add(show.clips, index, Arc::new(v)),
                Item::Marks(v) => add(show.marks, index, v),
                Item::Mark(n, v) => add(
                    &mut show
                        .marks
                        .iter_mut()
                        .find(|m| m.name.0 == n)
                        .ok_or_else(bad)?
                        .times,
                    index,
                    v,
                ),
                Item::Binding(n, v) => add(show.bindings(&n).ok_or_else(bad)?, index, v),
                Item::Node(v) => add(&mut show.graph.nodes, index, v),
                Item::Edge(v) => add(&mut show.graph.edges, index, v),
                _ => return Err(bad()),
            }
        }
    }
    .ok_or_else(|| s.reject("Index outside the collection"))?;
    match &mut s.member {
        Member::Route(i)
        | Member::Event(i)
        | Member::Action(_, i)
        | Member::Always(i)
        | Member::Edge(i)
        | Member::Binding(_, i)
        | Member::Mark(_, i) => *i = index,
        _ => {}
    }
    Ok(s)
}

fn add<T>(list: &mut Vec<T>, index: Option<usize>, v: T) -> Option<usize> {
    let i = index.unwrap_or(list.len());
    if i > list.len() {
        return None;
    }
    list.insert(i, v);
    Some(i)
}
