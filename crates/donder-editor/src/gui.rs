//! Dispatch by workflow at the editor boundary. Each operation receives
//! the same candidate and returns the model's typed changes.
use crate::{
    Proposal, Workspace,
    dto::*,
    setup,
    show::{Result, Show, invalid},
    spatial,
};
use donder_model::{
    data::*,
    edit::{Edit, Item, Site},
};
use donder_project_io::ProjectSession;

fn object(data: &ProjectSession, active: Id, site: &GuiSite) -> Result<Id> {
    if let Some(r) = &site.object {
        data.find_address(&r.path, &r.object_key)
            .ok_or_else(|| invalid("Unknown declaration"))
    } else {
        Ok(active)
    }
}

fn change(data: &ProjectSession, id: Id, field: &GuiField, v: &GuiValue) -> Result<Edit> {
    let site = Site::object(id);
    Ok(match (field, v) {
        (GuiField::Name, GuiValue::Text { text: name }) => Edit::Rename(site, name.clone()),
        (GuiField::Description, GuiValue::Description { description }) => {
            Edit::Describe(site, description.clone())
        }
        (GuiField::Duration, GuiValue::Seconds { seconds }) => {
            let Ok(Declaration::Sequence(seq)) = data.project.get(id) else {
                return Err(invalid("Expected a sequence"));
            };
            let mut seq = seq.clone();
            seq.duration = crate::show::duration(*seconds)?;
            Edit::Put(site, Item::Object(Declaration::Sequence(seq)))
        }
        (GuiField::Points, GuiValue::Curve { points }) => {
            let Ok(Declaration::Curve(c)) = data.project.get(id) else {
                return Err(invalid("Expected curve"));
            };
            let mut c = c.clone();
            c.points = points.iter().map(|p| (p.time, p.value)).collect();
            Edit::Put(site, Item::Object(Declaration::Curve(c)))
        }
        (GuiField::Points, GuiValue::Gradient { gradient }) => {
            let Ok(Declaration::Gradient(g)) = data.project.get(id) else {
                return Err(invalid("Expected gradient"));
            };
            let mut g = g.clone();
            let next = crate::show::params::stops(gradient)?;
            g.space = next.space;
            g.stops = next.stops;
            Edit::Put(site, Item::Object(Declaration::Gradient(g)))
        }
        _ => return Err(invalid("Incompatible declaration field")),
    })
}

impl Workspace {
    pub fn gui_edits(&self, revision: &str, batch: &[GuiEdit]) -> Result<Proposal> {
        self.require(revision)?;
        if let [GuiEdit::Project { edit }] = batch {
            return self.propose(revision, |data, _| setup::project_edit(data, edit.clone()));
        }
        let active = self
            .focus()
            .object
            .ok_or_else(|| invalid("Open a declaration"))?;
        if let [edit] = batch {
            match edit {
                GuiEdit::Layout { edit } => {
                    return self.propose(revision, |data, _| {
                        spatial::layout_edit(data, active, edit.clone())
                    });
                }
                GuiEdit::Fixture { edit } => {
                    return self.propose(revision, |data, _| {
                        spatial::fixture_edit(data, active, edit.clone())
                    });
                }
                GuiEdit::Put { sites, value }
                    if matches!(
                        &sites[..],
                        [GuiSite {
                            member: None,
                            field: GuiField::Whole,
                            ..
                        }]
                    ) =>
                {
                    let id = object(self.session(), active, &sites[0])?;
                    match value {
                        GuiValue::Controller { config, ports } => {
                            return self.propose(revision, |data, _| {
                                setup::controller_edit(data, id, config.clone(), ports.clone())
                            });
                        }
                        GuiValue::InputDevice { driver, controls } => {
                            return self.propose(revision, |data, _| {
                                setup::input_device_edit(data, id, driver.clone(), controls.clone())
                            });
                        }
                        GuiValue::Routes { routes } if id == self.session().project.root => {
                            return self.propose(revision, |data, _| {
                                setup::patch_edit(data, routes.clone())
                            });
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        if batch.iter().all(|edit| match edit {
            GuiEdit::Put { sites, value } => {
                !matches!(value, GuiValue::Count { .. }) && sites.iter().all(|s| s.member.is_none())
            }
            GuiEdit::Remove { sites } => sites.iter().all(|s| s.member.is_none()),
            _ => false,
        }) {
            let mut changes = vec![];
            for edit in batch {
                match edit {
                    GuiEdit::Put { sites, value } => {
                        for site in sites {
                            changes.push(change(
                                self.session(),
                                object(self.session(), active, site)?,
                                &site.field,
                                value,
                            )?);
                        }
                    }
                    GuiEdit::Remove { sites } => {
                        for site in sites {
                            if site.field != GuiField::Whole {
                                return Err(invalid("Expected a declaration"));
                            }
                            changes.push(Edit::Remove(Site::object(object(
                                self.session(),
                                active,
                                site,
                            )?)));
                        }
                    }
                    _ => return Err(invalid("Expected a declaration edit")),
                }
            }
            return self.edits(revision, &changes);
        }
        for e in batch {
            if let GuiEdit::Put { sites, .. } | GuiEdit::Remove { sites } = e {
                for s in sites {
                    if object(self.session(), active, s)? != active {
                        return Err(invalid("Member belongs to a different document"));
                    }
                }
            }
        }
        let (edits, selection) = Show::open(self.session(), self.focus())?.batch(batch)?;
        let mut proposal = self.edits(revision, &edits)?;
        proposal.selection = selection;
        Ok(proposal)
    }
}

impl From<donder_project_io::Position> for IoPosition {
    fn from(p: donder_project_io::Position) -> Self {
        Self {
            line: p.line,
            character: p.character,
        }
    }
}
impl From<&donder_project_io::Diagnostic> for IoDiagnostic {
    fn from(d: &donder_project_io::Diagnostic) -> Self {
        Self {
            path: d.path.clone(),
            range: Some(IoRange {
                start: d.start.into(),
                end: d.end.into(),
            }),
            severity: match d.severity {
                donder_project_io::Severity::Error => Severity::Error,
                donder_project_io::Severity::Warning => Severity::Warning,
            },
            code: format!("{:?}", d.code),
            message: d.message.clone(),
            fix: d.fix.clone(),
            related: d
                .related
                .iter()
                .map(|(path, p)| IoRelated {
                    path: path.clone(),
                    position: (*p).into(),
                })
                .collect(),
        }
    }
}
impl Workspace {
    /// Projection is read-only. Navigating to a deferred sequence demands
    /// its body in set_focus before this function is called.
    pub fn gui_document(&self, id: Id) -> Result<GuiDocument> {
        use GuiDocument as G;
        let data = self.session();
        let doc = data
            .owner(id)
            .and_then(|doc| data.document(doc))
            .ok_or_else(|| invalid("Unknown document"))?;
        if self.buffers().contains_key(&doc.path) {
            return Ok(G::Blocked {
                reason: "Apply or discard pending text to edit this document.".to_string(),
                diagnostics: self.diagnostics().iter().map(IoDiagnostic::from).collect(),
            });
        }
        let declaration = data.project.get(id).map_err(|e| invalid(e.message))?;
        let object_key = &data.project.names[&id];
        let path = &doc.path;
        Ok(match declaration {
            Declaration::Project(_) => G::Project {
                document: Box::new(setup::project(data)?),
            },
            Declaration::Controller(_) => G::Controller {
                document: Box::new(setup::controller(data, id)?),
            },
            Declaration::InputDevice(_) => G::InputDevice {
                document: Box::new(setup::input_device(data, id)?),
            },
            Declaration::FixtureDefinition(_) => G::Fixture {
                document: Box::new(self.fixture(id)?),
            },
            Declaration::Layout(_) => G::Layout {
                document: Box::new(self.layout(id)?),
            },
            Declaration::Sequence(_) => G::Sequence {
                document: Box::new(self.sequence_view(id)?),
            },
            Declaration::Console(_) => G::Console {
                document: Box::new(self.console(id)?),
            },
            Declaration::Curve(c) => G::Curve {
                document: Box::new(CurveGuiDocument {
                    path: path.clone(),
                    object_key: object_key.clone(),
                    description: c.description.clone(),
                    points: crate::show::params::project_points(&c.points),
                }),
            },
            Declaration::Gradient(g) => {
                let SequenceParamValue::Gradient { value } =
                    crate::show::params::gradient(&g.space, &g.stops, SequenceLibraryLink::Inline)
                else {
                    return Err(invalid("Expected gradient"));
                };
                G::Gradient {
                    document: Box::new(GradientGuiDocument {
                        path: path.clone(),
                        object_key: object_key.clone(),
                        description: g.description.clone(),
                        gradient: value.gradient,
                    }),
                }
            }
        })
    }

    pub fn copy_selection(&self, selection: &SequenceSelection) -> Result<String> {
        let show = Show::open(self.session(), self.focus())?;
        let mut clips = vec![];
        let mut marks = vec![];
        match selection {
            SequenceSelection::Clips { ids } => {
                for &id in ids {
                    clips.push(show.clip(id)?.name.0.clone())
                }
            }
            SequenceSelection::Marks { marks: refs } => {
                for r in refs {
                    let m = show
                        .marks
                        .get(r.collection_id.wrapping_sub(1))
                        .ok_or_else(|| invalid("Unknown marks"))?;
                    marks.push((m.name.0.clone(), r.index));
                }
            }
        }
        self.session().export_clipboard(show.id, &clips, &marks)
    }
    pub fn paste(
        &self,
        revision: &str,
        text: &str,
        seconds: f64,
        targets: &[(String, String)],
    ) -> Result<Proposal> {
        let at = crate::show::duration(seconds)?;
        self.propose(revision, |data, focus| {
            let id = focus.object.ok_or_else(|| invalid("Open a sequence"))?;
            focus.clips = data.paste_clipboard(id, text, at, targets)?;
            Ok(donder_model::edit::Changes {
                touched: [id].into(),
                repairs: vec![],
            })
        })
    }
    pub fn duplicate(
        &self,
        revision: &str,
        id: Id,
        path: String,
        name: String,
    ) -> Result<Proposal> {
        self.propose(revision, |data, focus| {
            data.demand(id).map_err(|issues| {
                invalid(
                    issues
                        .into_iter()
                        .map(|i| i.message)
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            })?;
            let mut object = data
                .project
                .get(id)
                .map_err(|e| invalid(e.message))?
                .clone();
            let doc = if let Some(d) = data.document_id(&path) {
                d
            } else {
                data.create_document(path)?
            };
            let new = data.reserve(doc, name, object.target())?;
            donder_model::edit::remap(id, &mut object, |r| {
                (r.link.id == id).then(|| Link {
                    id: new,
                    member: r.link.member.clone(),
                })
            });
            let changes = data.apply(&[Edit::Insert {
                owner: new,
                index: None,
                item: Item::Object(object),
            }])?;
            *focus = crate::Focus {
                object: Some(new),
                ..Default::default()
            };
            Ok(changes)
        })
    }
}

impl Workspace {
    /// Attribute a rejection to a field of the original draft. Ambiguous
    /// cross-field problems stay at document level.
    pub fn gui_problem(
        &self,
        edits: &[GuiEdit],
        error: &donder_project_io::SaveError,
    ) -> GuiProblem {
        let site = match error {
            donder_project_io::SaveError::Rejected(reason) => {
                setup::problem_site(self.session(), &reason.site, edits)
                    .or_else(|| self.input_site(edits, Some(&reason.site)))
            }
            _ => self.input_site(edits, None),
        };
        GuiProblem {
            site,
            message: error.to_string(),
        }
    }

    fn input_site(&self, edits: &[GuiEdit], rejected: Option<&Site>) -> Option<GuiSite> {
        use donder_model::edit::{Field, Member};
        let active = self.focus().object?;
        if matches!(edits, [GuiEdit::Fixture { .. } | GuiEdit::Layout { .. }]) {
            return spatial::problem_site(self.session(), active, edits);
        }
        let show = Show::open(self.session(), self.focus()).ok();
        let mut matches = edits
            .iter()
            .flat_map(|edit| match edit {
                GuiEdit::Put { sites, .. } | GuiEdit::Remove { sites } => sites.as_slice(),
                _ => &[],
            })
            .filter(|s| {
                let Some(at) = rejected else { return true };
                if object(self.session(), active, s).ok() != Some(at.owner) {
                    return false;
                }
                let member = match &s.member {
                    None => at.member == Member::Object,
                    Some(_) => show.as_ref().is_some_and(|show| {
                        show.site(s.member.as_ref())
                            .is_ok_and(|p| p.member == at.member)
                    }),
                };
                member
                    && match &at.field {
                        Field::Name => s.field == GuiField::Name,
                        Field::Description => s.field == GuiField::Description,
                        Field::Time => matches!(s.field, GuiField::Start | GuiField::Duration),
                        Field::Parameter(n, _) => {
                            matches!(&s.field,GuiField::Param{name} if n.0 == *name)
                        }
                        _ => true,
                    }
            });
        let first = matches.next()?;
        matches.next().is_none().then(|| first.clone())
    }
}
