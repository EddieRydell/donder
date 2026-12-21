//! Shared admission checks for loaded documents and typed edits.
mod console;
mod inputs;
mod outputs;
mod parameters;
use crate::geometry::Geometry;
use crate::program::audio::Requests;
use crate::{Definition, Problem, Project, data::*};
pub use outputs::ResolvedRoute;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

type Check<T = ()> = Result<T, String>;

fn require(valid: bool, message: &str) -> Check {
    if valid {
        Ok(())
    } else {
        Err(message.to_owned())
    }
}

pub(crate) fn unique<'a>(names: impl IntoIterator<Item = &'a Name>) -> Check {
    unique_indexed(names).map_err(|(_, message)| message)
}
fn unique_indexed<'a>(names: impl IntoIterator<Item = &'a Name>) -> Result<(), (usize, String)> {
    let mut seen = BTreeSet::new();
    for (i, Name(n)) in names.into_iter().enumerate() {
        if !n.starts_with(|c: char| c.is_ascii_lowercase())
            || !n
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            || matches!(n.as_str(), "import" | "from" | "true" | "false" | "none")
            || !seen.insert(n)
        {
            return Err((i, format!("Invalid or duplicate name '{n}'")));
        }
    }
    Ok(())
}

fn clock(t: Duration) -> Check {
    let micros = t.micros();
    require(micros <= u32::MAX as u64, "Time exceeds the portable clock")
}
fn length(t: Duration) -> Check {
    clock(t)?;
    require(t.micros() > 0, "Length must be at least half a microsecond")
}

impl Project {
    pub fn validate(&self) -> Result<(), Problem> {
        self.settings()?;
        let geo = self.geometry()?;
        for &id in self.objects.keys() {
            self.check_object(id, &geo)?;
        }
        Ok(())
    }
    pub fn validate_object(&self, id: Id) -> Result<(), Problem> {
        self.check_object(id, &self.geometry()?)
    }
    pub(crate) fn check_object(&self, id: Id, geo: &Geometry) -> Result<(), Problem> {
        let owner = |message| Problem::new(id, message);
        let result = match self.get(id)? {
            Declaration::Project(p) => {
                if p.format != crate::PROJECT_FORMAT_VERSION {
                    return Err(owner("Unsupported project format".into()));
                }
                if id != self.root || p.layout.member.is_some() {
                    return Err(owner("Invalid project root or layout".into()));
                }
                self.resolved_routes(geo)?;
                Ok(())
            }
            Declaration::FixtureDefinition(d) => unique(d.shapes.iter().map(|s| &s.name)),
            Declaration::Layout(_) if self.settings()?.layout.id != id => {
                Err("Project must have exactly one layout".into())
            }
            Declaration::Layout(l) => unique(l.items.iter().map(|i| match i {
                LayoutItem::Fixture { name, .. } | LayoutItem::Group { name, .. } => name,
            })),
            Declaration::Curve(c) => parameters::points(&c.points),
            Declaration::Gradient(g) => parameters::stops(&g.stops),
            Declaration::Controller(c) => return outputs::controller(id, c),
            Declaration::InputDevice(device) => return inputs::device(self, id, device),
            Declaration::Sequence(s) => {
                length(s.duration).map_err(owner)?;
                let limit = 250_000u64 * 1_000_000_000;
                require(
                    (1..=i64::from(u32::MAX)).contains(&s.frame_rate)
                        && s.duration.0 <= limit / s.frame_rate as u64,
                    "Expected positive frame rate and at most 250000 frames",
                )
                .map_err(owner)?;
                Show {
                    project: self,
                    id,
                    geo,
                    duration: Some(s.duration),
                    audio: s.audio.is_some(),
                    layers: &s.layers,
                    marks: &s.marks,
                    clips: &s.clips,
                    graph: &s.graph,
                }
                .validate(None)
            }
            Declaration::Console(c) => {
                require(
                    (1..=1000).contains(&c.frame_rate),
                    "Console frame rate must be 1 to 1000",
                )
                .map_err(owner)?;
                Show {
                    project: self,
                    id,
                    geo,
                    duration: None,
                    audio: false,
                    layers: &c.layers,
                    marks: &c.marks,
                    clips: &c.clips,
                    graph: &c.graph,
                }
                .validate(Some(c))
            }
        };
        result.map_err(owner)
    }
}

struct Show<'a> {
    project: &'a Project,
    id: Id,
    geo: &'a Geometry,
    duration: Option<Duration>,
    audio: bool,
    layers: &'a [Layer],
    marks: &'a [MarkCollection],
    clips: &'a [Arc<Clip>],
    graph: &'a Graph,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Site<'a> {
    Clip(&'a str, &'a str),
    Operator(&'a str, &'a str),
}
#[derive(Default)]
struct Drivers<'a> {
    times: BTreeMap<Site<'a>, Vec<(Duration, Duration)>>,
    played: BTreeSet<Site<'a>>,
    controls: BTreeMap<Site<'a>, &'a Link>,
}

fn member(owner: Id, link: &Link) -> Check<&str> {
    if owner == link.id
        && let Some(MemberRef::Name(n)) = &link.member
    {
        return Ok(n);
    }
    Err("Expected a named member of this declaration".into())
}

impl<'a> Show<'a> {
    fn end(&self, start: Duration, duration: Duration) -> Check<Duration> {
        clock(start)?;
        if duration.0 > 0 {
            length(duration)?
        }
        let end = Duration(start.0 + duration.0);
        clock(end)?;
        require(
            duration.0 == 0 || end.micros() > start.micros(),
            "Timed interval rounds to zero microseconds",
        )?;
        require(
            self.duration.is_none_or(|d| end <= d),
            "Timed item exceeds sequence duration",
        )?;
        Ok(end)
    }
    fn layer(&self, link: &Link) -> Check {
        let name = member(self.id, link)?;
        require(
            self.layers.iter().any(|l| l.name.0 == name),
            "Unknown layer",
        )
    }
    fn mark(&self, link: &Link) -> Check {
        let name = member(self.id, link)?;
        require(
            self.marks.iter().any(|l| l.name.0 == name),
            "Unknown mark collection",
        )
    }
    fn clip(&self, link: &Link) -> Check<&'a Clip> {
        let name = member(self.id, link)?;
        self.clips
            .iter()
            .find(|c| c.name.0 == name)
            .map(Arc::as_ref)
            .ok_or_else(|| format!("Unknown clip '{name}'"))
    }
    fn script(&self, link: &Link, operator: bool) -> Check<&'a Definition> {
        require(link.member.is_none(), "Expected script declaration")?;
        self.project
            .definition(link, operator)
            .map_err(|e| e.message)
    }
    fn driver(&self, script: &Link, operator: bool, params: &Params, name: &Name) -> Check {
        let def = self.script(script, operator)?;
        def.check_driver(params, name)
    }
}
impl Definition {
    pub(crate) fn check_driver(&self, params: &Params, name: &Name) -> Check {
        let Some(parameter) = self
            .parameter(&name.0)
            .filter(|p| p.automatable(self) && p.constraints.is_empty())
        else {
            return Err(format!("Unknown or non-automatable parameter '{}'", name.0));
        };
        require(
            !params
                .iter()
                .any(|(n, v)| n == name && parameter.follows_curve(v)),
            "Parameter already follows its own curve",
        )
    }
}
impl<'a> Show<'a> {
    fn binding(&self, b: &'a Binding, played: bool) -> Check<Site<'a>> {
        match b {
            Binding::ClipParam { clip, param } => {
                let clip = self.clip(clip)?;
                let ClipContent::Effect { effect, params, .. } = &clip.content else {
                    return Err("Expected effect clip".into());
                };
                require(
                    matches!(clip.placement, Placement::Played { .. }) == played,
                    "Wrong clip placement for binding",
                )?;
                self.driver(effect, false, params, param)?;
                Ok(Site::Clip(&clip.name.0, &param.0))
            }
            Binding::NodeParam { node, param } => {
                let n = member(self.id, node)?;
                for op in &self.graph.nodes {
                    if let Node::OperatorNode {
                        name,
                        operator,
                        params,
                        ..
                    } = op
                        && name.0 == n
                    {
                        self.driver(operator, true, params, param)?;
                        return Ok(Site::Operator(&name.0, &param.0));
                    }
                }
                Err("Unknown operator node".into())
            }
        }
    }
    fn validate(&self, console: Option<&'a Console>) -> Check {
        require(!self.layers.is_empty(), "Missing default layer")?;
        unique(self.layers.iter().map(|l| &l.name))?;
        unique(self.marks.iter().map(|m| &m.name))?;
        unique(self.clips.iter().map(|c| &c.name))?;
        for m in self.marks {
            require(
                console.is_none() || m.times.is_empty(),
                "Console marks must start empty",
            )?;
            for MarkTime(at, d, label) in &m.times {
                self.end(*at, *d)?;
                require(
                    label.as_ref().is_none_or(|l| !l.contains(['\r', '\n'])),
                    "Mark labels must use one line",
                )?;
            }
        }
        let mut requests = Requests::default();
        self.graph(&mut requests)?;
        let mut drivers = Drivers::default();
        let layout = self.project.settings().map_err(|e| e.message)?.layout.id;
        for c in self.clips {
            let target = member(layout, &c.target)?;
            require(self.geo.targets.contains_key(target), "Unknown clip target")?;
            if let Placement::Timed { start, duration } = c.placement {
                length(duration)?;
                self.end(start, duration)?;
            } else {
                require(console.is_some(), "Sequences require timed clips")?;
            }
            match &c.content {
                ClipContent::Effect {
                    layer,
                    effect,
                    params,
                    ..
                } => {
                    self.layer(layer)?;
                    self.parameters(self.script(effect, false)?, params, &mut requests)
                        .map_err(|e| format!("Clip '{}': {e}", c.name.0))?;
                    if let Placement::Played { values } = &c.placement {
                        for v in values {
                            parameters::window(v.window)?;
                            self.driver(effect, false, params, &v.param)?;
                            require(
                                drivers.played.insert(Site::Clip(&c.name.0, &v.param.0)),
                                "Duplicate played parameter",
                            )?;
                        }
                    }
                }
                ClipContent::Automation { curve, bindings } => {
                    let Placement::Timed { start, duration } = c.placement else {
                        return Err("Automation must be timed".into());
                    };
                    self.curve(curve)?;
                    let end = Duration(start.0 + duration.0);
                    for b in bindings {
                        parameters::window(b.window)?;
                        drivers
                            .times
                            .entry(self.binding(&b.binding, false)?)
                            .or_default()
                            .push((start, end));
                    }
                }
            }
        }
        for times in drivers.times.values_mut() {
            times.sort_unstable();
            require(
                times.windows(2).all(|w| w[0].1 <= w[1].0),
                "Duplicate or overlapping automation",
            )?;
        }
        if let Some(c) = console {
            self.events(c, &mut drivers)?
        }
        Ok(())
    }
    fn graph(&self, requests: &mut Requests) -> Check {
        let mut nodes = BTreeMap::new();
        let mut ports = BTreeSet::new();
        let mut operators = Vec::new();
        for (i, node) in self.graph.nodes.iter().enumerate() {
            let (name, (x, y)) = match node {
                Node::LayerNode { layer, position } => {
                    self.layer(layer)?;
                    (
                        MemberRef::Layer(member(self.id, layer)?.to_owned()),
                        position,
                    )
                }
                Node::OperatorNode {
                    name,
                    operator,
                    params,
                    position,
                } => {
                    let def = self.script(operator, true)?;
                    self.parameters(def, params, requests)
                        .map_err(|e| format!("Operator '{}': {e}", name.0))?;
                    operators.push(name);
                    require(name.0 != "root", "Operator cannot be named root")?;
                    for input in &def.inputs {
                        ports.insert(MemberRef::Port(name.0.clone(), input.0.clone()));
                    }
                    (MemberRef::Name(name.0.clone()), position)
                }
                Node::RootNode { position } => (MemberRef::Root, position),
            };
            require(x.is_finite() && y.is_finite(), "Invalid graph position")?;
            require(nodes.insert(name, i).is_none(), "Duplicate graph node")?;
        }
        unique(operators)?;
        require(
            nodes.contains_key(&MemberRef::Root),
            "Graph needs one output",
        )?;
        let mut outgoing = vec![Vec::new(); nodes.len()];
        let mut degree = vec![0usize; nodes.len()];
        for Edge { from, to } in &self.graph.edges {
            require(
                from.id == self.id && to.id == self.id,
                "Graph edge crosses show boundary",
            )?;
            let Some(source @ (MemberRef::Layer(_) | MemberRef::Name(_))) = &from.member else {
                return Err("Expected layer or operator output".into());
            };
            let dest = match &to.member {
                Some(MemberRef::Root) => MemberRef::Root,
                Some(port @ MemberRef::Port(n, _)) if ports.contains(port) => {
                    MemberRef::Name(n.clone())
                }
                _ => return Err("Expected a known operator input or root".into()),
            };
            let a = *nodes.get(source).ok_or("Unknown output node")?;
            let b = *nodes.get(&dest).ok_or("Unknown destination")?;
            outgoing[a].push(b);
            degree[b] += 1;
        }
        // Process every connected component, including dormant branches.
        let mut ready: Vec<_> = (0..nodes.len()).filter(|&i| degree[i] == 0).collect();
        while let Some(i) = ready.pop() {
            for &j in &outgoing[i] {
                degree[j] -= 1;
                if degree[j] == 0 {
                    ready.push(j)
                }
            }
        }
        require(degree.iter().all(|&n| n == 0), "Cyclic graph")
    }
}

#[cfg(test)]
pub(crate) mod tests;
