use crate::{Focus, dto::*};
use donder_model::{
    data::*,
    edit::{self, Edit, Item, Member, Site},
};
use donder_project_io::{ProjectSession, SaveError};
use std::sync::Arc;

mod graph;
pub(crate) mod params;
mod timeline;

pub(crate) type Result<T> = std::result::Result<T, SaveError>;
pub(crate) fn invalid(msg: impl Into<String>) -> SaveError {
    SaveError::Invalid(msg.into())
}

pub(crate) fn duration(t: f64) -> Result<Duration> {
    let nanos = (t * 1e9).round();
    if t < 0. || !(0. ..u64::MAX as f64).contains(&nanos) {
        return Err(invalid("Invalid time"));
    }
    Ok(Duration(nanos as u64))
}
pub(crate) fn seconds(t: Duration) -> f64 {
    t.0 as f64 / 1e9
}
pub(crate) fn color(s: &str) -> Result<Color> {
    let hex = s
        .strip_prefix('#')
        .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| invalid("Expected #rrggbb"))?;
    let [_, r, g, b] = u32::from_str_radix(hex, 16)
        .map_err(|_| invalid("Invalid color"))?
        .to_be_bytes();
    Ok([r, g, b])
}
pub(crate) fn hex([r, g, b]: Color) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}
fn by_id<T>(items: &[T], id: usize) -> Result<&T> {
    items
        .get(id.wrapping_sub(1))
        .ok_or_else(|| invalid(format!("Unknown member {id}")))
}
pub(crate) fn link(id: Id, member: MemberRef) -> Link {
    Link {
        id,
        member: Some(member),
    }
}
use crate::fresh;

pub(crate) struct Show<'a> {
    pub session: &'a ProjectSession,
    pub id: Id,
    pub length: Option<Duration>,
    pub clips: &'a [Arc<Clip>],
    pub marks: &'a [MarkCollection],
    pub layers: &'a [Layer],
    pub graph: &'a Graph,
}

impl<'a> Show<'a> {
    pub(crate) fn open(session: &'a ProjectSession, focus: &Focus) -> Result<Self> {
        let id = focus
            .object
            .ok_or_else(|| invalid("Open a sequence in the editor."))?;
        let (length, clips, marks, layers, graph) =
            match session.project.get(id).map_err(|e| invalid(e.message))? {
                Declaration::Sequence(s) => {
                    (Some(s.duration), &s.clips, &s.marks, &s.layers, &s.graph)
                }
                Declaration::Console(s) => (None, &s.clips, &s.marks, &s.layers, &s.graph),
                _ => return Err(invalid("Open a sequence or console.")),
            };
        Ok(Self {
            session,
            id,
            length,
            clips,
            marks,
            layers,
            graph,
        })
    }
    pub(crate) fn clip(&self, id: usize) -> Result<&Clip> {
        Ok(by_id(self.clips, id)?)
    }
    pub(crate) fn layer(&self, id: usize) -> Result<&Layer> {
        by_id(self.layers, id)
    }
    pub(crate) fn node(&self, id: usize) -> Result<&Node> {
        by_id(&self.graph.nodes, id)
    }
    pub(crate) fn local(&self, name: &str) -> Link {
        link(self.id, MemberRef::Name(name.into()))
    }
    pub(crate) fn fixture(&self, id: usize) -> Result<Link> {
        let p = &self.session.project;
        let layout = p.layout().map_err(|e| invalid(e.message))?;
        let (LayoutItem::Fixture { name, .. } | LayoutItem::Group { name, .. }) =
            by_id(&layout.items, id)?;
        Ok(link(
            p.settings().map_err(|e| invalid(e.message))?.layout.id,
            MemberRef::Name(name.0.clone()),
        ))
    }
    pub(crate) fn site(&self, m: Option<&GuiMember>) -> Result<Site> {
        use GuiMember as M;
        Ok(Site::member(
            self.id,
            match m {
                None => Member::Object,
                Some(
                    M::Port { .. }
                    | M::Control { .. }
                    | M::Route { .. }
                    | M::LayoutItem { .. }
                    | M::Shape { .. },
                ) => {
                    return Err(invalid("Expected a show member"));
                }
                Some(M::Event { id }) => {
                    let Ok(Declaration::Console(c)) = self.session.project.get(self.id) else {
                        return Err(invalid("Expected a console"));
                    };
                    by_id(&c.events, *id)?;
                    Member::Event(id - 1)
                }
                Some(M::Clip { id }) => Member::Clip(self.clip(*id)?.name.0.clone()),
                Some(M::Layer { id }) => Member::Layer(self.layer(*id)?.name.0.clone()),
                Some(M::Node { id }) => Member::Node(edit::node(self.node(*id)?)),
                Some(M::Edge { id }) => {
                    by_id(&self.graph.edges, *id)?;
                    Member::Edge(id - 1)
                }
                Some(M::Marks { id }) => Member::Marks(by_id(self.marks, *id)?.name.0.clone()),
                Some(M::Mark { collection, index }) => {
                    let marks = by_id(self.marks, *collection)?;
                    marks
                        .times
                        .get(*index)
                        .ok_or_else(|| invalid("Unknown mark"))?;
                    Member::Mark(marks.name.0.clone(), *index)
                }
                Some(M::Binding { clip, index }) => {
                    let clip = self.clip(*clip)?;
                    let ClipContent::Automation { bindings, .. } = &clip.content else {
                        return Err(invalid("Expected an automation clip"));
                    };
                    bindings
                        .get(*index)
                        .ok_or_else(|| invalid("Unknown binding"))?;
                    Member::Binding(clip.name.0.clone(), *index)
                }
            },
        ))
    }
    pub(crate) fn insert(&self, item: Item) -> Edit {
        Edit::Insert {
            owner: self.id,
            index: None,
            item,
        }
    }
    fn binding_site(&self, s: &GuiSite) -> Result<(Site, String, Bound)> {
        let (Some(GuiMember::Clip { id }), GuiField::Binding { target }) = (&s.member, &s.field)
        else {
            return Err(invalid("Expected an automation binding"));
        };
        let c = self.clip(*id)?;
        let ClipContent::Automation { bindings, .. } = &c.content else {
            return Err(invalid("Expected automation"));
        };
        let bound = self.bound(target)?;
        let (i, old) = bindings
            .iter()
            .enumerate()
            .find(|(_, b)| b.binding == bound.binding)
            .ok_or_else(|| invalid("Missing binding"))?;
        Ok((
            Site::member(self.id, Member::Binding(c.name.0.clone(), i)),
            c.name.0.clone(),
            old.clone(),
        ))
    }
    fn put(&self, s: &GuiSite, v: &GuiValue) -> Result<Edit> {
        use {GuiField as F, GuiValue as V};
        let site = self.site(s.member.as_ref())?;
        match (&s.field, v) {
            (F::Binding { .. }, V::Window { window }) => {
                let (site, name, mut bound) = self.binding_site(s)?;
                bound.window = (window.low, window.high);
                Ok(Edit::Put(site, Item::Binding(name, bound)))
            }
            (F::Name, V::Text { text }) => Ok(Edit::Rename(site, text.clone())),
            (F::Description, V::Description { description }) => {
                Ok(Edit::Describe(site, description.clone()))
            }
            (F::Param { name }, V::Param { value }) => Ok(Edit::Parameter(
                site,
                Name(name.clone()),
                Some(self.input(value)?),
            )),
            _ => match &s.member {
                Some(GuiMember::Clip { id }) => {
                    let clip = self.clip(*id)?;
                    if let V::Seconds { seconds } = v {
                        let Placement::Timed {
                            start,
                            duration: length,
                        } = clip.placement
                        else {
                            return Err(invalid("Played clip"));
                        };
                        let t = duration(*seconds)?;
                        let (start, duration) = match s.field {
                            F::Start => (t, length),
                            F::Duration => (start, t),
                            _ => return Err(invalid("Expected a time field")),
                        };
                        return Ok(Edit::Retime {
                            site,
                            start,
                            duration,
                            stretch: false,
                        });
                    }
                    let mut c = clip.clone();
                    match (&s.field, v, &mut c.content) {
                        (F::Points, V::Curve { points }, ClipContent::Automation { curve, .. }) => {
                            *curve = InlineCurve::Curve {
                                points: points.iter().map(|p| (p.time, p.value)).collect(),
                            };
                        }
                        (
                            F::Points,
                            V::AudioCurve { settings },
                            ClipContent::Automation { curve, .. },
                        ) => {
                            let Value::Curve(next) =
                                self.input(&SequenceParamValue::AudioCurve {
                                    settings: settings.clone(),
                                })?
                            else {
                                return Err(invalid("Expected an audio curve"));
                            };
                            *curve = next;
                        }
                        (F::Target, V::Target { target }, _) => {
                            c.target = self.fixture(target.fixture)?
                        }
                        (F::Layer, V::Id { id }, ClipContent::Effect { layer, .. }) => {
                            *layer = self.local(&self.layer(*id)?.name.0)
                        }
                        (F::Scope, V::Scope { scope }, ClipContent::Effect { scope: old, .. }) => {
                            *old = match scope {
                                SequenceClipScope::PerFixture => Scope::PerFixture,
                                SequenceClipScope::WholeTarget => Scope::WholeTarget,
                            }
                        }
                        (
                            F::Definition,
                            V::Effect {
                                effect,
                                initial_color,
                            },
                            ClipContent::Effect {
                                effect: old,
                                params,
                                ..
                            },
                        ) => {
                            // A mixed selection may already contain clips using this
                            // effect. Their authored values and links still apply.
                            if self.reference(old.id)? != *effect {
                                (*old, *params) = self.initial(effect, false, initial_color)?;
                            }
                        }
                        _ => return Err(invalid("Incompatible clip field and value")),
                    }
                    Ok(Edit::Put(site, Item::Clip(c)))
                }
                Some(GuiMember::Marks { id }) => {
                    let mut m = by_id(self.marks, *id)?.clone();
                    match (&s.field, v) {
                        (F::Color, V::Color { color: c }) => m.color = color(c)?,
                        (F::Points, V::Marks { marks }) => {
                            m.times = marks
                                .iter()
                                .map(|p| {
                                    Ok(MarkTime(
                                        duration(p.time_seconds)?,
                                        duration(p.duration_seconds)?,
                                        p.label.clone(),
                                    ))
                                })
                                .collect::<Result<_>>()?
                        }
                        _ => return Err(invalid("Incompatible marks field and value")),
                    }
                    Ok(Edit::Put(site, Item::Marks(m)))
                }
                Some(GuiMember::Layer { id }) => {
                    let mut layer = self.layer(*id)?.clone();
                    match (&s.field, v) {
                        (F::Color, V::Color { color: c }) => layer.color = color(c)?,
                        (F::Enabled, V::Bool { value }) => layer.enabled = *value,
                        _ => return Err(invalid("Incompatible layer field and value")),
                    }
                    Ok(Edit::Put(site, Item::Layer(layer)))
                }
                _ => Err(invalid("Incompatible field and value")),
            },
        }
    }

    pub(crate) fn batch(
        &self,
        batch: &[GuiEdit],
    ) -> Result<(Vec<Edit>, Option<SequenceSelection>)> {
        let mut selection = None;
        let mut edits = vec![];
        for e in batch {
            match e {
                GuiEdit::Put { sites, value } => {
                    for s in sites {
                        if matches!(
                            value,
                            GuiValue::Actions { .. }
                                | GuiValue::OptionalSeconds { .. }
                                | GuiValue::Count { .. }
                        ) && self.length.is_none()
                        {
                            self.console_put(s, value, &mut edits)?;
                        } else {
                            edits.push(self.put(s, value)?);
                        }
                    }
                }
                GuiEdit::Remove { sites } => {
                    for s in sites {
                        if let GuiField::Binding { .. } = s.field {
                            edits.push(Edit::Remove(self.binding_site(s)?.0));
                            continue;
                        }
                        if s.member.is_none() || s.field != GuiField::Whole {
                            return Err(invalid("Select a member to remove"));
                        }
                        edits.push(Edit::Remove(self.site(s.member.as_ref())?));
                    }
                }
                GuiEdit::Console { edit } => self.console_edit(edit, &mut edits)?,
                GuiEdit::Layout { .. } | GuiEdit::Project { .. } | GuiEdit::Fixture { .. } => {
                    return Err(invalid("Expected a composition edit"));
                }
                GuiEdit::Sequence { edit } => {
                    if self.length.is_none() {
                        return Err(invalid("Expected a sequence"));
                    }
                    selection = self.timeline(edit, &mut edits)?;
                }
            }
        }
        // All client ordinals refer to the snapshot that produced this batch.
        // Replace or append first, then delete from the end of each list.
        // Once a removal is applied the next member inherits that position,
        // so detect repeated requests before the candidate changes at all.
        let mut removals = std::collections::BTreeSet::new();
        for edit in &edits {
            if let Edit::Remove(site) = edit
                && !removals.insert(site)
            {
                return Err(invalid("The same item was selected for removal twice"));
            }
        }
        edits.sort_by_key(|e| match e {
            Edit::Remove(site) => match site.member {
                Member::Edge(i)
                | Member::Mark(_, i)
                | Member::Binding(_, i)
                | Member::Event(i)
                | Member::Always(i) => Some(std::cmp::Reverse(i)),
                _ => None,
            },
            _ => None,
        });
        Ok((edits, if batch.len() == 1 { selection } else { None }))
    }
}
