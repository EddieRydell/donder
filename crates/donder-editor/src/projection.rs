//! GUI projection. IDs are one-based, scoped to the workspace revision.
//! Keep heavy parameter data out of the timeline until the inspector asks.
use crate::{
    Focus, Workspace,
    dto::*,
    show::{
        Result, Show, hex, invalid,
        params::{initial, project_points},
        seconds,
    },
};
use donder_model::{Definition, Parameter, ResourceKind as R, Type as Ty, data::*, edit};
use donder_values::{Kind, Scalar};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;

macro_rules! records {
    ($( $name:ident { $( $field:ident : $ty:ty ),* $(,)? } )*)=>{
        $(
            #[derive(Clone,Debug,PartialEq,Serialize,Deserialize,Type)]
            #[serde(rename_all="camelCase")]
            pub struct $name {$(pub $field:$ty),*}
        )*
    }
}
records! {
    SequenceLayer{id:usize,name:String,description:Option<String>,color:String,enabled:bool}
    SequenceMarkCollection{id:usize,name:String,description:Option<String>,color:String,
        marks_seconds:Vec<f64>,mark_durations_seconds:Vec<f64>,mark_labels:Vec<Option<String>>}
    SequenceLane{label:String,target:SequenceTarget,kind:LaneKind,depth:usize,occurrences:usize}
    SequenceEffectDefinition{name:String,description:Option<String>,effect:Reference}
    SequenceGraphOperatorDefinition{operator:Reference,display_name:String,description:Option<String>,inputs:Vec<String>}
    SequenceCurveLibraryItem{path:String,object_key:String,display_name:String,points:Vec<SequenceCurvePoint>}
    SequenceGradientLibraryItem{path:String,object_key:String,display_name:String,gradient:SequenceGradient}
    SequenceGraphNode{id:usize,x:f32,y:f32,kind:NodeKind}
    CompositionGraph{nodes:Vec<SequenceGraphNode>,edges:Vec<GraphConnection>,operator_catalog:Vec<SequenceGraphOperatorDefinition>}
    GuiClip{id:usize,name:String,description:Option<String>,target:SequenceTarget,placement:GuiPlacement,content:GuiContent,always_length_seconds:Option<f64>}
    SequenceBinding{target:SequenceAutomationTarget,window:GuiWindow}
    ParamAutomation{clip_id:usize,window:GuiWindow}
    SequenceParamRange{min:f64,max:f64}
    SequenceParamOption{name:String,fields:Vec<SequenceClipParam>}
    SequenceClipParam{name:String,description:Option<String>,kind:ParamKind,value:SequenceParamValue,editable:bool,
        range:Option<SequenceParamRange>,options:Vec<SequenceParamOption>,new_item:Option<SequenceParamValue>,
        supports_automation:bool,automations:Vec<ParamAutomation>}
    SequenceClipDetails{id:usize,params:Vec<SequenceClipParam>}
    SequenceAudio{path:String,resolved_path:String,exists:bool}
    Composition{
        source_ref:Reference,name:String,description:Option<String>,frame_rate:u32,layers:Vec<SequenceLayer>,
        mark_collections:Vec<SequenceMarkCollection>,targets:Vec<SequenceLane>,clips:Vec<GuiClip>,
        effect_definitions:Vec<SequenceEffectDefinition>,composition_graph:CompositionGraph,
        curve_library:Vec<SequenceCurveLibraryItem>,gradient_library:Vec<SequenceGradientLibraryItem>,
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SequenceGuiDocument {
    #[serde(flatten)]
    pub composition: Composition,
    pub duration_seconds: f64,
    pub audio: Option<SequenceAudio>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum LaneKind {
    Fixture,
    Group,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum ParamKind {
    Int,
    Float,
    Bool,
    Text,
    Enum,
    Color,
    Curve,
    Gradient,
    Image,
    Font,
    Marks,
    Array { element: Box<ParamKind> },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum NodeKind {
    Layer {
        layer_id: usize,
        layer_name: String,
        layer_color: String,
        enabled: bool,
    },
    Operator {
        name: String,
        operator: Reference,
        params: Vec<SequenceClipParam>,
    },
    Root,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum GuiPlacement {
    Timed {
        start_seconds: f64,
        duration_seconds: f64,
    },
    Played {
        values: Vec<crate::console::ConsolePlayedValue>,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum GuiContent {
    Effect {
        effect: Reference,
        effect_name: String,
        layer_id: usize,
        scope: SequenceClipScope,
    },
    Automation {
        curve: Vec<SequenceCurvePoint>,
        audio: Option<AudioCurveSettings>,
        bindings: Vec<SequenceBinding>,
    },
}
impl From<(f32, f32)> for GuiWindow {
    fn from((low, high): (f32, f32)) -> Self {
        Self { low, high }
    }
}
fn element(ty: &Ty) -> Result<&Ty> {
    if let Ty::Product(items) = ty
        && let Some(Ty::Field(_, element)) = items.first()
    {
        return Ok(element);
    }
    Err(invalid("Expected array element"))
}
pub(crate) fn kind(ty: &Ty) -> Result<ParamKind> {
    use ParamKind as K;
    Ok(match ty {
        Ty::Scalar(Kind::Int) => K::Int,
        Ty::Scalar(Kind::Float) => K::Float,
        Ty::Scalar(Kind::Bool) => K::Bool,
        Ty::Scalar(Kind::Color) => K::Color,
        Ty::Text => K::Text,
        Ty::Enum(_) => K::Enum,
        Ty::Resource(R::Curve) => K::Curve,
        Ty::Resource(R::Gradient) => K::Gradient,
        Ty::Resource(R::Marks) => K::Marks,
        Ty::Resource(R::Font) => K::Font,
        Ty::Resource(R::Image) => K::Image,
        Ty::Product(_) => K::Array {
            element: Box::new(kind(element(ty)?)?),
        },
        _ => return Err(invalid("Invalid parameter type")),
    })
}

impl Show<'_> {
    pub(crate) fn target(&self, b: &Binding) -> Result<SequenceAutomationTarget> {
        use SequenceAutomationTarget as T;
        Ok(match b {
            Binding::ClipParam { clip, param } => T::ClipParam {
                clip_id: self
                    .clips
                    .iter()
                    .position(|c| Some(c.name.0.as_str()) == clip.name())
                    .ok_or_else(|| invalid("Unknown effect clip"))?
                    + 1,
                param: param.0.clone(),
            },
            Binding::NodeParam { node, param } => T::CompositionNodeParam {
                node_id: self.node_id(
                    node.member
                        .as_ref()
                        .ok_or_else(|| invalid("Unknown operator"))?,
                )?,
                param: param.0.clone(),
            },
        })
    }
    fn node_id(&self, node: &MemberRef) -> Result<usize> {
        self.graph
            .nodes
            .iter()
            .position(|v| edit::node(v) == *node)
            .map(|i| i + 1)
            .ok_or_else(|| invalid("Unknown graph node"))
    }
    pub(crate) fn connections(&self) -> Result<Vec<GraphConnection>> {
        self.graph
            .edges
            .iter()
            .map(|edge| {
                let from_node = self.node_id(
                    edge.from
                        .member
                        .as_ref()
                        .ok_or_else(|| invalid("Expected node"))?,
                )?;
                let (to_node, input) = match &edge.to.member {
                    Some(MemberRef::Root) => (self.node_id(&MemberRef::Root)?, None),
                    Some(MemberRef::Port(n, p)) => {
                        (self.node_id(&MemberRef::Name(n.clone()))?, Some(p.clone()))
                    }
                    _ => return Err(invalid("Expected node input")),
                };
                Ok(GraphConnection {
                    from_node,
                    to_node,
                    input,
                })
            })
            .collect()
    }
    fn param(
        &self,
        def: &Definition,
        p: &Parameter,
        value: Option<&Value>,
        target: Option<SequenceAutomationTarget>,
    ) -> Result<SequenceClipParam> {
        let range = match p.range {
            Some((Scalar::Int(lo), Scalar::Int(hi))) => Some(SequenceParamRange {
                min: lo.into(),
                max: hi.into(),
            }),
            Some((Scalar::Float(lo), Scalar::Float(hi))) => Some(SequenceParamRange {
                min: lo.get().ok_or_else(|| invalid("Invalid minimum"))?.into(),
                max: hi.get().ok_or_else(|| invalid("Invalid maximum"))?.into(),
            }),
            _ => None,
        };
        let default;
        let value = if let Some(v) = value.or(p.default.as_ref()) {
            v
        } else {
            default = initial(def, p, [255; 3])?;
            &default
        };
        let mut options = vec![];
        if let Some(variants) = def.variants(&p.ty) {
            for v in variants {
                options.push(SequenceParamOption {
                    name: v.name.clone(),
                    fields: v
                        .fields
                        .iter()
                        .map(|p| self.param(def, p, None, None))
                        .collect::<Result<_>>()?,
                });
            }
        }
        let new_item = if let Ty::Product(_) = p.ty {
            let item = Parameter {
                ty: element(&p.ty)?.clone(),
                default: None,
                ..p.clone()
            };
            Some(self.project_value(def, &item.ty, &initial(def, &item, [255; 3])?)?)
        } else {
            None
        };
        let mut automations = Vec::new();
        if let Some(target) = &target {
            let binding = self.bound(target)?.binding;
            for (i, c) in self.clips.iter().enumerate() {
                if let ClipContent::Automation { bindings, .. } = &c.content
                    && let Some(b) = bindings.iter().find(|b| b.binding == binding)
                {
                    automations.push(ParamAutomation {
                        clip_id: i + 1,
                        window: b.window.into(),
                    });
                }
            }
        }
        Ok(SequenceClipParam {
            name: p.name.0.clone(),
            description: p.description.clone(),
            kind: kind(&p.ty)?,
            value: self.project_value(def, &p.ty, value)?,
            editable: true,
            range,
            options,
            new_item,
            supports_automation: target.is_some() && p.automatable(def) && p.constraints.is_empty(),
            automations,
        })
    }
    fn inspector(
        &self,
        script: &Link,
        params: &Params,
        id: usize,
        operator: bool,
    ) -> Result<Vec<SequenceClipParam>> {
        let def = self
            .session
            .project
            .definition(script, operator)
            .map_err(|e| invalid(e.message))?;
        def.parameters
            .iter()
            .map(|p| {
                let param = p.name.0.clone();
                let target = if operator {
                    SequenceAutomationTarget::CompositionNodeParam { node_id: id, param }
                } else {
                    SequenceAutomationTarget::ClipParam { clip_id: id, param }
                };
                self.param(
                    def,
                    p,
                    params.iter().find(|(n, _)| *n == p.name).map(|(_, v)| v),
                    Some(target),
                )
            })
            .collect()
    }
    pub(crate) fn clip_details(&self, id: usize) -> Result<SequenceClipDetails> {
        let params = match &self.clip(id)?.content {
            ClipContent::Effect { effect, params, .. } => {
                self.inspector(effect, params, id, false)?
            }
            ClipContent::Automation { .. } => vec![],
        };
        Ok(SequenceClipDetails { id, params })
    }

    /// The same target can occur at several positions in the layout tree.
    /// Traverse in author order. A slice still refers to its owning fixture.
    pub(crate) fn lanes(&self) -> Result<Vec<SequenceLane>> {
        let layout = self
            .session
            .project
            .layout()
            .map_err(|e| invalid(e.message))?;
        let map = layout
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let (LayoutItem::Fixture { name, .. } | LayoutItem::Group { name, .. }) = item;
                (&name.0, i + 1)
            })
            .collect::<BTreeMap<_, _>>();
        let mut pending = layout
            .root
            .iter()
            .rev()
            .map(|name| (name, 0usize))
            .collect::<Vec<_>>();
        let mut occurrences = vec![0; map.len()];
        let mut lanes = vec![];
        while let Some((name, depth)) = pending.pop() {
            let &fixture = map
                .get(&name.0)
                .ok_or_else(|| invalid("Missing layout item"))?;
            occurrences[fixture - 1] += 1;
            let kind = match &layout.items[fixture - 1] {
                LayoutItem::Fixture { .. } => LaneKind::Fixture,
                LayoutItem::Group { members, .. } => {
                    for member in members.iter().rev() {
                        let name = match member {
                            Member::Name(n) => n,
                            Member::Slice(s) => &s.fixture,
                        };
                        pending.push((name, depth + 1));
                    }
                    LaneKind::Group
                }
            };
            lanes.push(SequenceLane {
                kind,
                label: name.0.clone(),
                depth,
                target: SequenceTarget { fixture },
                occurrences: 0,
            });
        }
        for l in &mut lanes {
            l.occurrences = occurrences[l.target.fixture - 1];
        }
        Ok(lanes)
    }

    fn layer_id(&self, layer: &Link) -> Result<usize> {
        self.layers
            .iter()
            .position(|l| Some(l.name.0.as_str()) == layer.name())
            .map(|i| i + 1)
            .ok_or_else(|| invalid("Unknown layer"))
    }
    fn display_node(&self, id: usize, n: &Node) -> Result<SequenceGraphNode> {
        let (&(x, y), kind) = match n {
            Node::RootNode { position } => (position, NodeKind::Root),
            Node::LayerNode { layer, position } => {
                let layer_id = self.layer_id(layer)?;
                let l = self.layer(layer_id)?;
                (
                    position,
                    NodeKind::Layer {
                        layer_id,
                        layer_name: l.name.0.clone(),
                        layer_color: hex(l.color),
                        enabled: l.enabled,
                    },
                )
            }
            Node::OperatorNode {
                operator,
                name,
                params,
                position,
            } => (
                position,
                NodeKind::Operator {
                    name: name.0.clone(),
                    operator: self.reference(operator.id)?,
                    params: self.inspector(operator, params, id, true)?,
                },
            ),
        };
        Ok(SequenceGraphNode { id, x, y, kind })
    }

    fn display_clip(
        &self,
        id: usize,
        c: &Clip,
        targets: &BTreeMap<&str, usize>,
    ) -> Result<GuiClip> {
        let target = SequenceTarget {
            fixture: *targets
                .get(c.target.name().ok_or_else(|| invalid("No clip target"))?)
                .ok_or_else(|| invalid("Missing fixture"))?,
        };
        let placement = match &c.placement {
            Placement::Timed { start, duration } => GuiPlacement::Timed {
                start_seconds: seconds(*start),
                duration_seconds: seconds(*duration),
            },
            Placement::Played { values } => GuiPlacement::Played {
                values: values.iter().map(crate::console::played).collect(),
            },
        };
        let content = match &c.content {
            ClipContent::Effect {
                effect,
                layer,
                scope,
                ..
            } => GuiContent::Effect {
                effect: self.reference(effect.id)?,
                effect_name: self.session.project.names[&effect.id].clone(),
                layer_id: self.layer_id(layer)?,
                scope: match scope {
                    Scope::PerFixture => SequenceClipScope::PerFixture,
                    Scope::WholeTarget => SequenceClipScope::WholeTarget,
                },
            },
            ClipContent::Automation { curve, bindings } => {
                let (curve, audio) = match crate::show::params::curve_value(curve) {
                    SequenceParamValue::Curve { value } => (value.points, None),
                    SequenceParamValue::AudioCurve { settings } => (vec![], Some(settings)),
                    _ => return Err(invalid("Expected automation curve")),
                };
                GuiContent::Automation {
                    curve,
                    audio,
                    bindings: bindings
                        .iter()
                        .map(|b| {
                            Ok(SequenceBinding {
                                target: self.target(&b.binding)?,
                                window: b.window.into(),
                            })
                        })
                        .collect::<Result<_>>()?,
                }
            }
        };
        Ok(GuiClip {
            id,
            name: c.name.0.clone(),
            description: c.description.clone(),
            target,
            placement,
            content,
            always_length_seconds: self.always_length(c),
        })
    }

    pub(crate) fn view(&self) -> Result<Composition> {
        let p = &self.session.project;
        let (description, rate) = match p.get(self.id).map_err(|e| invalid(e.message))? {
            Declaration::Sequence(s) => (&s.description, s.frame_rate),
            Declaration::Console(s) => (&s.description, s.frame_rate),
            _ => return Err(invalid("Expected composition")),
        };
        let targets = self.lanes()?;
        let lookup = p
            .layout()
            .map_err(|e| invalid(e.message))?
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let (LayoutItem::Fixture { name, .. } | LayoutItem::Group { name, .. }) = item;
                (name.0.as_str(), i + 1)
            })
            .collect::<BTreeMap<_, _>>();
        let clips = self
            .clips
            .iter()
            .enumerate()
            .map(|(i, c)| self.display_clip(i + 1, c, &lookup))
            .collect::<Result<_>>()?;
        let mut effect_definitions = vec![];
        let mut operator_catalog = vec![];
        let mut gradient_library = vec![];
        let mut curve_library = vec![];
        for (&id, d) in &p.scripts {
            let name = p.names[&id].clone();
            let description = d.description.clone();
            if d.operator {
                operator_catalog.push(SequenceGraphOperatorDefinition {
                    operator: self.reference(id)?,
                    display_name: name,
                    description,
                    inputs: d.inputs.iter().map(|n| n.0.clone()).collect(),
                });
            } else {
                effect_definitions.push(SequenceEffectDefinition {
                    effect: self.reference(id)?,
                    name,
                    description,
                });
            }
        }
        for (&id, d) in &p.objects {
            match d.as_ref() {
                Declaration::Curve(c) => {
                    let Reference { path, object_key } = self.reference(id)?;
                    curve_library.push(SequenceCurveLibraryItem {
                        path,
                        display_name: object_key.clone(),
                        object_key,
                        points: project_points(&c.points),
                    });
                }
                Declaration::Gradient(g) => {
                    let Reference { path, object_key } = self.reference(id)?;
                    let SequenceParamValue::Gradient { value } = crate::show::params::gradient(
                        &g.space,
                        &g.stops,
                        SequenceLibraryLink::Inline,
                    ) else {
                        return Err(invalid("Expected gradient"));
                    };
                    gradient_library.push(SequenceGradientLibraryItem {
                        path,
                        display_name: object_key.clone(),
                        object_key,
                        gradient: value.gradient,
                    });
                }
                _ => {}
            }
        }
        Ok(Composition {
            name: p.names[&self.id].clone(),
            description: description.clone(),
            frame_rate: rate as u32,
            source_ref: self.reference(self.id)?,
            layers: self
                .layers
                .iter()
                .enumerate()
                .map(|(i, l)| SequenceLayer {
                    id: i + 1,
                    name: l.name.0.clone(),
                    description: l.description.clone(),
                    enabled: l.enabled,
                    color: hex(l.color),
                })
                .collect(),
            mark_collections: self
                .marks
                .iter()
                .enumerate()
                .map(|(i, m)| SequenceMarkCollection {
                    id: i + 1,
                    name: m.name.0.clone(),
                    description: m.description.clone(),
                    color: hex(m.color),
                    marks_seconds: m.times.iter().map(|t| seconds(t.0)).collect(),
                    mark_durations_seconds: m.times.iter().map(|t| seconds(t.1)).collect(),
                    mark_labels: m.times.iter().map(|t| t.2.clone()).collect(),
                })
                .collect(),
            targets,
            clips,
            effect_definitions,
            gradient_library,
            curve_library,
            composition_graph: CompositionGraph {
                operator_catalog,
                edges: self.connections()?,
                nodes: self
                    .graph
                    .nodes
                    .iter()
                    .enumerate()
                    .map(|(i, n)| self.display_node(i + 1, n))
                    .collect::<Result<_>>()?,
            },
        })
    }
}
impl Workspace {
    pub fn sequence_view(&self, id: Id) -> Result<SequenceGuiDocument> {
        let show = Show::open(
            self.session(),
            &Focus {
                object: Some(id),
                ..Default::default()
            },
        )?;
        let Ok(Declaration::Sequence(seq)) = self.session().project.get(id) else {
            return Err(invalid("Expected sequence"));
        };
        let audio = seq.audio.as_ref().map(|path| {
            let resolved = self.session().path().join(&path.0);
            SequenceAudio {
                path: path.0.clone(),
                resolved_path: resolved.to_string_lossy().into_owned(),
                exists: resolved.is_file(),
            }
        });
        Ok(SequenceGuiDocument {
            composition: show.view()?,
            duration_seconds: seconds(seq.duration),
            audio,
        })
    }
    pub fn clip_details(&self, id: Id, clips: &[usize]) -> Result<Vec<SequenceClipDetails>> {
        let show = Show::open(
            self.session(),
            &Focus {
                object: Some(id),
                ..Default::default()
            },
        )?;
        clips.iter().map(|&id| show.clip_details(id)).collect()
    }
}
