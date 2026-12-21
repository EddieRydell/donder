//! Local editor commands. The host drops the authoring lock before using
//! the immutable project in a Preview response.
use crate::{
    Workspace,
    dto::{GuiEdit, GuiField, GuiMember, GuiSite, GuiValue, SequenceParamValue},
    show::{Result, Show, duration, hex, invalid, seconds},
};
use donder_model::{
    Definition,
    data::*,
    edit::{Edit, Member, Site},
};
use donder_project_io::{ProjectSession, SaveError};
use donder_values::Tick;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::sync::Arc;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Context {
    pub from: Option<f64>,
    pub to: Option<f64>,
    pub effects: bool,
    pub graph: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preview {
    pub output: std::path::PathBuf,
    pub at: Option<f64>,
    pub from: Option<f64>,
    pub to: Option<f64>,
    pub fps: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PreviewRange {
    Frame(Tick),
    Video {
        from: Tick,
        to: Option<Tick>,
        fps: u32,
    },
}

impl Preview {
    /// Both disk and attached exports use this range. An absent video end
    /// means the duration of the sequence in the captured session.
    pub fn range(&self) -> Result<PreviewRange> {
        fn tick(t: f64) -> Result<Tick> {
            let micros = (t * 1e6).round();
            if t < 0. || !(0. ..=u32::MAX as f64).contains(&micros) {
                return Err(invalid("Time outside the player clock"));
            }
            Ok(Tick(micros as u32))
        }
        let ext = self
            .output
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match (ext.as_str(), self.at, self.from, self.to, self.fps) {
            ("png", Some(t), None, None, None) => Ok(PreviewRange::Frame(tick(t)?)),
            ("mp4", None, from, to, fps) => {
                let from = tick(from.unwrap_or_default())?;
                let to = to.map(tick).transpose()?;
                let fps = fps.unwrap_or(30);
                if !(1..=120).contains(&fps) || to.is_some_and(|end| end <= from) {
                    return Err(invalid("Video needs a nonempty range and 1 to 120 fps"));
                }
                Ok(PreviewRange::Video { from, to, fps })
            }
            _ => Err(invalid(
                "Use .png with --at or .mp4 with optional --from, --to and --fps.",
            )),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Command {
    Info,
    Context(Context),
    Select {
        revision: String,
        ids: Vec<usize>,
    },
    Move {
        revision: String,
        seconds: f64,
    },
    Set {
        revision: String,
        name: String,
        value: SequenceParamValue,
    },
    Edit {
        revision: String,
        edits: Vec<GuiEdit>,
    },
    Preview(Preview),
}

pub enum Response {
    Data(Json),
    Preview {
        session: Arc<ProjectSession>,
        sequence: Id,
        request: Preview,
    },
}

impl Show<'_> {
    fn values(&self, d: &Definition, params: &Params) -> Result<Json> {
        let mut values = serde_json::Map::new();
        for p in &d.parameters {
            if let Some(v) = params
                .iter()
                .find(|(n, _)| *n == p.name)
                .map(|(_, v)| v)
                .or(p.default.as_ref())
            {
                values.insert(p.name.0.clone(), json!(self.project_value(d, &p.ty, v)?));
            }
        }
        Ok(Json::Object(values))
    }
    fn catalog(&self, operator: bool) -> Result<Vec<Json>> {
        self.session
            .project
            .scripts
            .iter()
            .filter(|(_, d)| d.operator == operator)
            .map(|(&id, d)| {
                let params = d
                    .parameters
                    .iter()
                    .map(|p| {
                        Ok(json!({
                            "name": p.name.0,
                            "description": p.description,
                            "kind": crate::projection::kind(&p.ty)?,
                            "automatable": p.automatable(d) && p.constraints.is_empty()
                        }))
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok(
                    json!({"reference":self.reference(id)?,"description":d.description,
                "inputs":d.inputs.iter().map(|i|&i.0).collect::<Vec<_>>(),
                "parameters":params,"defaults":self.values(d,&vec![])?}),
                )
            })
            .collect()
    }
    fn graph_context(&self) -> Result<Json> {
        let nodes=self.graph.nodes.iter().enumerate().map(|(i,n)|{
            let (pos,mut j)=match n{
                Node::LayerNode{layer,position}=>(position,json!({"type":"layer","name":layer.name()})),
                Node::RootNode{position}=>(position,json!({"type":"root"})),
                Node::OperatorNode{operator,name,params,position}=>{
                    let d=self.session.project.definition(operator,true).map_err(|e|invalid(e.message))?;
                    (position,json!({"type":"operator","name":name.0,"operator":self.reference(operator.id)?,"params":self.values(d,params)?}))
                }
            };
            j["id"]=json!(i+1);j["x"]=json!(pos.0);j["y"]=json!(pos.1);
            Ok(j)
        }).collect::<Result<Vec<_>>>()?;
        let edges=self.connections()?.into_iter().enumerate().map(|(i,c)|{
            json!({"id":i+1,"fromNode":c.from_node,"toNode":c.to_node,"input":c.input})
        }).collect::<Vec<_>>();
        Ok(json!({"nodes":nodes,"edges":edges,"operators":self.catalog(true)?}))
    }
    fn context(&self, query: &Context, selected: &[String], out: &mut Json) -> Result<()> {
        let from = query.from.unwrap_or_default();
        let to = query.to.unwrap_or(f64::INFINITY);
        let range = query.from.is_some() || query.to.is_some();
        if from < 0. || from >= to {
            return Err(invalid("Invalid context range"));
        }
        let intersects = |s: Duration, d: Duration| {
            seconds(s) < to
                && (seconds(s) >= from || seconds(Duration(s.0.saturating_add(d.0))) > from)
        };
        let mut clips = vec![];
        let mut selection = vec![];
        for (i, c) in self.clips.iter().enumerate() {
            let Placement::Timed { start, duration } = c.placement else {
                continue;
            };
            let chosen = selected.contains(&c.name.0);
            if chosen {
                selection.push(i + 1);
            }
            if !(if range {
                intersects(start, duration)
            } else {
                chosen
            }) {
                continue;
            }
            let mut j = json!({"id":i+1,"name":c.name.0,"description":c.description,"target":c.target.name(),
                "start":seconds(start),"duration":seconds(duration)});
            match &c.content {
                ClipContent::Effect {
                    layer,
                    scope,
                    effect,
                    params,
                } => {
                    j["layer"] = json!(layer.name());
                    j["scope"] = json!(match scope {
                        Scope::PerFixture => "perFixture",
                        Scope::WholeTarget => "wholeTarget",
                    });
                    j["effect"] = json!(self.reference(effect.id)?);
                    let d = self
                        .session
                        .project
                        .definition(effect, false)
                        .map_err(|e| invalid(e.message))?;
                    j["params"] = self.values(d, params)?;
                }
                ClipContent::Automation { bindings, .. } => {
                    j["bindings"] = json!(
                        bindings
                            .iter()
                            .map(|b| {
                                let (key, name, p) = match &b.binding {
                                    Binding::ClipParam { clip, param } => {
                                        ("clip", clip.name(), &param.0)
                                    }
                                    Binding::NodeParam { node, param } => {
                                        ("node", node.name(), &param.0)
                                    }
                                };
                                json!({(key):name,"param":p,"window":b.window})
                            })
                            .collect::<Vec<_>>()
                    );
                }
            }
            clips.push(j);
        }
        out["clips"] = json!(clips);
        out["selection"] = json!(selection);
        out["sequence"] = json!(self.session.project.names[&self.id]);
        out["duration"] = json!(self.length.map(seconds));
        out["layers"]=json!(self.layers.iter().enumerate().map(|(i,l)|json!({"id":i+1,"name":l.name.0,"color":hex(l.color),"enabled":l.enabled})).collect::<Vec<_>>());
        out["marks"]=json!(self.marks.iter().enumerate().map(|(i,m)|json!({"id":i+1,"name":m.name.0,
            "times":m.times.iter().filter(|t|range&&intersects(t.0,t.1)).map(|t|json!({"time":seconds(t.0),"duration":seconds(t.1),"label":t.2})).collect::<Vec<_>>()
        })).collect::<Vec<_>>());
        if query.graph {
            out["graph"] = self.graph_context()?;
        }
        if query.effects {
            out["effects"] = json!(self.catalog(false)?);
        }
        Ok(())
    }
}

impl Workspace {
    fn info(&self) -> Json {
        let active = self
            .focus()
            .object
            .and_then(|id| self.session().owner(id))
            .and_then(|doc| self.session().document(doc));
        json!({"pid":std::process::id(),"project":self.session().path(),"activeFile":active.map(|d|&d.path)})
    }
    fn context(&self, q: &Context) -> Result<Json> {
        let mut out = self.info();
        let f = self.focus();
        let (undo, redo) = self.history();
        out["revision"] = json!(self.revision());
        out["playhead"] = json!(f.playhead);
        out["playbackRange"] = json!(f.range);
        out["visible"] = json!(f.visible);
        out["focus"] = json!(f.object.map(|id| &self.session().project.names[&id]));
        out["history"] = json!({"undo":undo,"redo":redo});
        out["pendingSaves"] = json!(
            self.session()
                .documents()
                .filter(|(_, d)| d.dirty())
                .map(|(_, d)| &d.path)
                .collect::<Vec<_>>()
        );
        out["saveError"] = json!(self.save_error());
        out["buffers"] = json!(self.buffers().keys().collect::<Vec<_>>());
        if let Ok(show) = self.sequence() {
            show.context(q, &f.clips, &mut out)?;
        } else {
            out["sequence"] = Json::Null;
        }
        Ok(out)
    }
    fn sequence(&self) -> Result<Show<'_>> {
        Show::open(self.session(), self.focus())
            .ok()
            .filter(|s| s.length.is_some())
            .ok_or_else(|| invalid("Open a GUI sequence in the editor."))
    }
    pub fn command(&mut self, command: Command) -> std::result::Result<Response, SaveError> {
        match command {
            Command::Info => return Ok(Response::Data(self.info())),
            Command::Context(query) => return self.context(&query).map(Response::Data),
            Command::Preview(mut request) => {
                let sequence = self.sequence()?.id;
                if request.at.is_none()
                    && request
                        .output
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
                {
                    request.at = Some(self.focus().playhead);
                }
                request.range()?;
                return Ok(Response::Preview {
                    session: self.snapshot(),
                    sequence,
                    request,
                });
            }
            Command::Select { revision, ids } => {
                self.require(&revision)?;
                let show = self.sequence()?;
                let mut next = self.focus().clone();
                next.clips.clear();
                for id in ids {
                    let name = &show.clip(id)?.name.0;
                    if !next.clips.contains(name) {
                        next.clips.push(name.clone());
                    }
                }
                self.set_focus(next)?;
            }
            Command::Edit { revision, edits } => {
                self.require(&revision)?;
                self.sequence()?;
                if edits.iter().any(|e| match e {
                    GuiEdit::Put { sites, .. } | GuiEdit::Remove { sites } => sites
                        .iter()
                        .any(|s| s.member.is_none() || s.object.is_some()),
                    GuiEdit::Sequence { .. } => false,
                    _ => true,
                }) {
                    return Err(invalid("Declaration edits belong in the desktop."));
                }
                let proposal = self.gui_edits(&revision, &edits)?;
                self.accept(proposal, false)?;
            }
            Command::Move {
                revision,
                seconds: offset,
            } => {
                self.require(&revision)?;
                let show = self.sequence()?;
                let mut edits = vec![];
                for c in show
                    .clips
                    .iter()
                    .filter(|c| self.focus().clips.contains(&c.name.0))
                {
                    let Placement::Timed {
                        start,
                        duration: length,
                    } = c.placement
                    else {
                        return Err(invalid("Expected timed clips"));
                    };
                    let site = Site::member(show.id, Member::Clip(c.name.0.clone()));
                    edits.push(Edit::Retime {
                        site,
                        start: duration(seconds(start) + offset)?,
                        duration: length,
                        stretch: false,
                    });
                }
                let proposal = self.edits(&revision, &edits)?;
                self.accept(proposal, false)?;
            }
            Command::Set {
                revision,
                name,
                value,
            } => {
                self.require(&revision)?;
                let show = self.sequence()?;
                let sites = show
                    .clips
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| self.focus().clips.contains(&c.name.0))
                    .map(|(i, _)| GuiSite {
                        object: None,
                        member: Some(GuiMember::Clip { id: i + 1 }),
                        field: GuiField::Param { name: name.clone() },
                    })
                    .collect();
                let proposal = self.gui_edits(
                    &revision,
                    &[GuiEdit::Put {
                        sites,
                        value: GuiValue::Param { value },
                    }],
                )?;
                self.accept(proposal, false)?;
            }
        }
        self.context(&Context::default()).map(Response::Data)
    }
}
