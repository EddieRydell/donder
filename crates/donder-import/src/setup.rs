//! Build one typed setup from source nodes in channel order. Slot offsets
//! are zero-based internally. Only FSEQ start addresses are one-based.
use crate::{Error, Report, identifier};
use donder_model::{
    data as d,
    edit::{Edit, Item, Site},
};
use donder_project_io::ProjectSession;
use glam::DVec3;
use std::collections::{BTreeMap, BTreeSet};
mod geometry;

#[derive(Default)]
pub(crate) struct Names(BTreeSet<String>);
impl Names {
    pub(crate) fn fresh(&mut self, source: &str) -> String {
        let base = identifier(source);
        let mut name = base.clone();
        let mut i = 1;
        while !self.0.insert(name.clone()) {
            i += 1;
            name = format!("{base}_{i}");
        }
        name
    }
}
#[derive(Clone)]
pub(crate) struct Patch {
    pub bank: usize,
    pub channel: usize,
    pub encoding: d::Encoding,
    pub gamma: f32,
    pub brightness: f32,
}
impl Patch {
    pub(crate) fn width(&self) -> usize {
        match &self.encoding {
            d::Encoding::Rgb { .. } => 3,
            d::Encoding::Rgbw { .. } => 4,
            d::Encoding::Channels { colors } => colors.len(),
        }
    }
    pub(crate) fn follows(&self, p: &Self) -> bool {
        self.bank == p.bank
            && self.channel == p.channel + p.width()
            && self.encoding == p.encoding
            && self.gamma == p.gamma
            && self.brightness == p.brightness
    }
}
pub(crate) struct Fixture {
    pub name: String,
    pub points: Vec<DVec3>,
    pub patch: Vec<Patch>,
}

#[derive(Clone, Copy)]
pub(crate) struct Universe {
    pub number: usize,
    pub absolute: usize,
    pub size: usize,
}

pub(crate) struct Device<'a> {
    pub name: &'a str,
    pub address: &'a str,
    pub priority: Option<i64>,
    pub universes: Vec<Universe>,
}

#[derive(Default)]
pub(crate) struct Setup {
    pub fixtures: Vec<Fixture>,
    pub groups: Vec<(String, Vec<d::Member>)>,
    pub curves: Vec<(String, d::Curve)>,
    pub gradients: Vec<(String, d::Gradient)>,
    pub names: Names,
    banks: Vec<(String, d::Controller)>,
    controllers: Names,
    pub report: Report,
}

/// Estimate in source preview precision before routing or partitioning
/// models. Neither overlapping channels nor submodels change the scale.
pub(crate) fn inferred_scale<'a>(spacing: f64, models: impl Iterator<Item = &'a [DVec3]>) -> f64 {
    let mut distances = models
        .flat_map(|p| {
            p.windows(2)
                .map(|w| w[0].as_vec3().distance(w[1].as_vec3()))
        })
        .filter(|d| *d > 0. && d.is_finite())
        .collect::<Vec<_>>();
    if distances.is_empty() {
        return spacing;
    }
    let median = distances.len() / 2;
    spacing / f64::from(*distances.select_nth_unstable_by(median, f32::total_cmp).1)
}

impl Setup {
    /// Group active universes in FSEQ order, retaining their absolute slots.
    pub(crate) fn networks(&mut self, devices: &[Device<'_>]) -> BTreeMap<usize, (usize, usize)> {
        let mut routes = BTreeMap::new();
        for (index, device) in devices.iter().enumerate() {
            let next = devices.get(index + 1).and_then(|d| d.universes.first());
            self.network(device, next, &mut routes);
        }
        routes
    }

    fn network(
        &mut self,
        device: &Device<'_>,
        next: Option<&Universe>,
        routes: &mut BTreeMap<usize, (usize, usize)>,
    ) {
        let name = device.name;
        let address = device.address;
        let mut rest = &device.universes[..];
        while let Some(&first) = rest.first() {
            let mut count = 1;
            while count < rest.len() {
                let prior = rest[count - 1];
                let u = rest[count];
                if prior.size != first.size
                    || u.size > first.size
                    || u.number != prior.number + 1
                    || u.absolute != prior.absolute + prior.size
                {
                    break;
                }
                // Short tails normally send zeros through the nominal width.
                // A following active output can already own those FSEQ slots.
                if u.size < first.size
                    && rest
                        .get(count + 1)
                        .or(next)
                        .is_some_and(|after| after.absolute - u.absolute < first.size)
                {
                    self.report.messages.push(format!(
                        "{name}: split universe {} at FSEQ {} to avoid overlapping channels",
                        u.number,
                        u.absolute + 1
                    ));
                    break;
                }
                count += 1;
            }
            let ports = vec![d::Port {
                name: "1".into(),
                description: None,
            }];
            let fseq_channel = Some(first.absolute as i64 + 1);
            let channels = first.size as i64;
            let start_universe = first.number as i64;
            let universes = count as i64;
            let protocol = if let Some(priority) = device.priority {
                let mode = if address == "MULTICAST" {
                    d::E131Mode::Multicast
                } else {
                    d::E131Mode::Unicast {
                        destination: address.into(),
                    }
                };
                d::Protocol::E131 {
                    sender_name: "Donder".into(),
                    bind_address: "0.0.0.0".into(),
                    priority,
                    mode,
                    start_universe,
                    universes,
                    channels,
                    fseq_channel,
                    ports,
                }
            } else {
                let mode = if address == "255.255.255.255" {
                    d::ArtNetMode::Broadcast
                } else {
                    d::ArtNetMode::Unicast
                };
                d::Protocol::ArtNet {
                    bind_address: "0.0.0.0:6454".into(),
                    destination: format!("{address}:6454"),
                    mode,
                    start_universe,
                    universes,
                    channels,
                    fseq_channel,
                    ports,
                }
            };
            for u in &rest[..count] {
                routes.insert(u.absolute, (self.banks.len(), u.absolute - first.absolute));
            }
            self.banks.push((
                self.controllers.fresh(name),
                d::Controller {
                    description: Some(name.into()),
                    protocol,
                },
            ));
            rest = &rest[count..];
        }
    }

    pub(crate) fn install(mut self, s: &mut ProjectSession, scale: f64) -> Result<Report, Error> {
        if !scale.is_finite() || scale <= 0. {
            return Err(Error("Invalid preview scale".into()));
        }
        self.report.pixels = self.fixtures.iter().map(|f| f.points.len()).sum();
        self.report.groups = self.groups.len();
        self.report.curves = self.curves.len();
        self.report.gradients = self.gradients.len();
        self.report
            .messages
            .push(format!("One layout unit spans {scale:.6} m."));
        let mut edits = Vec::new();
        let mut register =
            |s: &mut ProjectSession, doc, name, decl: d::Declaration| -> Result<d::Id, Error> {
                let owner = s.reserve(doc, name, decl.target())?;
                edits.push(Edit::Insert {
                    owner,
                    index: None,
                    item: Item::Object(decl),
                });
                Ok(owner)
            };
        let mut ids = Vec::new();
        if !self.banks.is_empty() {
            let d = s.create_document("controllers/controllers.data.donder".into())?;
            for (name, c) in self.banks {
                ids.push(register(s, d, name, d::Declaration::Controller(c))?);
            }
        }
        for (path, items) in [
            (
                "curves/library.data.donder",
                self.curves
                    .into_iter()
                    .map(|(name, item)| (name, d::Declaration::Curve(item)))
                    .collect::<Vec<_>>(),
            ),
            (
                "gradients/library.data.donder",
                self.gradients
                    .into_iter()
                    .map(|(name, item)| (name, d::Declaration::Gradient(item)))
                    .collect(),
            ),
        ] {
            if !items.is_empty() {
                let d = s.create_document(path.into())?;
                for (name, value) in items {
                    register(s, d, name, value)?;
                }
            }
        }
        let mut root = s.project.settings()?.clone();
        let layout_id = root.layout.id;
        let doc = s
            .owner(layout_id)
            .ok_or_else(|| Error("Layout has no owning file".into()))?;
        let mut layout = s.project.layout()?.clone();
        let mut ends = BTreeMap::new();
        let mut defs = Names(
            s.document(doc)
                .unwrap()
                .declarations
                .iter()
                .map(|key| s.project.names[key].clone())
                .collect(),
        );
        let mut names = Vec::new();
        let mut members = BTreeSet::new();
        for f in self.fixtures {
            if f.points.is_empty()
                || f.points.len() > 1_000_000
                || (!f.patch.is_empty() && f.patch.len() != f.points.len())
            {
                return Err(Error(format!("Invalid fixture size for {}", f.name)));
            }
            let (transform, shapes) = geometry::shapes(&f.points, scale)?;
            let definition = register(
                s,
                doc,
                defs.fresh(&f.name),
                d::Declaration::FixtureDefinition(d::FixtureDefinition {
                    description: None,
                    shapes,
                }),
            )?;
            let name = d::Name(f.name.clone());
            names.push(name.clone());
            layout.items.push(d::LayoutItem::Fixture {
                name,
                description: None,
                definition: d::Link {
                    id: definition,
                    member: None,
                },
                transform,
            });
            let mut at = 0;
            while at < f.patch.len() {
                let first = &f.patch[at];
                let mut end = at + 1;
                while end < f.patch.len() && f.patch[end].follows(&f.patch[end - 1]) {
                    end += 1;
                }
                let pixels = (end - at != f.patch.len()).then_some(d::PixelSpan {
                    start: at as i64,
                    count: (end - at) as i64,
                });
                let prior = ends.entry(first.bank).or_insert(0);
                let start = if *prior == first.channel {
                    d::RouteStart::Next
                } else {
                    d::RouteStart::Channel {
                        channel: first.channel as i64,
                    }
                };
                *prior = first.channel + first.width() * (end - at);
                root.routes.push(d::Route {
                    target: d::Link {
                        id: layout_id,
                        member: Some(d::MemberRef::Name(f.name.clone())),
                    },
                    pixels,
                    reverse: false,
                    controller: d::Link {
                        id: ids[first.bank],
                        member: None,
                    },
                    port: "1".into(),
                    start,
                    encoding: first.encoding.clone(),
                    gamma: first.gamma,
                    brightness: first.brightness,
                    dither: false,
                });
                at = end;
            }
        }
        self.report.fixtures = names.len();
        for (name, children) in self.groups {
            for child in &children {
                if let d::Member::Name(name) = child {
                    members.insert(name.clone());
                }
            }
            let name = d::Name(name);
            names.push(name.clone());
            layout.items.push(d::LayoutItem::Group {
                name,
                description: None,
                members: children,
            });
        }
        layout.root = names.into_iter().filter(|n| !members.contains(n)).collect();
        self.report.controllers = ids.len();
        self.report.routes = root.routes.len();
        edits.push(Edit::Put(
            Site::object(layout_id),
            Item::Object(d::Declaration::Layout(layout)),
        ));
        edits.push(Edit::Put(
            Site::object(s.project.root),
            Item::Object(d::Declaration::Project(root)),
        ));
        let changes = s.apply(&edits)?;
        if !changes.repairs.is_empty() {
            return Err(Error("Imported setup requires unresolved repairs".into()));
        }
        s.project.validate()?;
        Ok(self.report)
    }
}
