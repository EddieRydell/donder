use super::*;

pub(super) struct Layers {
    pub rows: Vec<Layer>,
    pub graph: Graph,
    by_effect: BTreeMap<String, String>,
    default: String,
}
impl Layers {
    pub(super) fn assigned(&self, id: &str) -> &str {
        self.by_effect.get(id).unwrap_or(&self.default)
    }
    pub(super) fn new(
        session: &ProjectSession,
        doc: &Xml,
        owner: Id,
        report: &mut Report,
    ) -> Result<Self, Error> {
        let sequence = doc.child("SequenceLayers").unwrap_or(doc);
        let mut layers: Vec<_> = entries(sequence, "Layers").iter().collect();
        layers.sort_by_key(|l| {
            l.value("LayerLevel")
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(0)
        });
        let mut names = Names::default();
        let mut ids = BTreeMap::new();
        let mut rows = Vec::new();
        let mut graph = Graph {
            nodes: Vec::new(),
            edges: Vec::new(),
        };
        let mut prev = None;
        let mut default = None;
        let node = |member| Link {
            id: owner,
            member: Some(member),
        };
        let mut x = 0.;
        for layer in layers.into_iter().map(Some).chain(
            sequence
                .child("Layers")
                .is_none_or(|l| l.children.is_empty())
                .then_some(None),
        ) {
            let source = layer.and_then(|l| l.value("LayerName")).unwrap_or("base");
            let name = names.fresh(source);
            if let Some(l) = layer {
                let key = guid(required(l, "Id")?);
                if ids.insert(key.clone(), name.clone()).is_some() {
                    return Err(bad("Duplicate sequence layer ID"));
                }
                if l.value("Type") == Some("Default") {
                    default = Some(name.clone())
                }
            }
            let y = rows.len() as f32 * 160.;
            rows.push(Layer {
                name: Name(name.clone()),
                description: Some(source.into()),
                color: [98, 168, 207],
                enabled: true,
            });
            graph.nodes.push(Node::LayerNode {
                layer: member(owner, &name),
                position: (0., y),
            });
            let high = node(MemberRef::Layer(name));
            let Some(low) = prev else {
                prev = Some(high);
                continue;
            };
            let filter = entries(doc, "_layerMixingFilterSurrogates")
                .iter()
                .find(|f| {
                    f.value("LayerReferenceId").map(guid)
                        == layer.and_then(|l| l.value("Id")).map(guid)
                });
            let (op, params) = operator(doc, filter, report);
            let (operator, definition) = definitions(session, op, true)?;
            let [top, bottom] = definition.inputs.as_slice() else {
                return Err(bad(format!("Expected two inputs on {op}")));
            };
            let mixer = names.fresh(&format!("mix_{}", rows.len()));
            for (from, port) in [(high, top), (low, bottom)] {
                graph.edges.push(Edge {
                    from,
                    to: node(MemberRef::Port(mixer.clone(), port.0.clone())),
                });
            }
            x += 240.;
            graph.nodes.push(Node::OperatorNode {
                name: Name(mixer.clone()),
                operator: link(operator),
                params,
                position: (x, y),
            });
            prev = Some(member(owner, &mixer));
        }
        graph.nodes.push(Node::RootNode {
            position: (x + 240., 0.),
        });
        graph.edges.push(Edge {
            from: prev.ok_or_else(|| bad("Missing base layer"))?,
            to: node(MemberRef::Root),
        });
        let mut by_effect = BTreeMap::new();
        for mapping in entries(sequence, "_effectLayerMap").iter().chain(
            entries(doc, "_effectLayerMap")
                .iter()
                .filter(|_| doc.child("SequenceLayers").is_some()),
        ) {
            let key = guid(required(mapping, "Key")?);
            let id = guid(required(mapping, "Value")?);
            let Some(name) = ids.get(&id) else {
                return Err(bad(format!("Missing sequence layer {id}")));
            };
            by_effect.insert(key, name.clone());
        }
        Ok(Self {
            default: default.unwrap_or_else(|| rows[0].name.0.clone()),
            rows,
            graph,
            by_effect,
        })
    }
}

fn operator(doc: &Xml, filter: Option<&Xml>, report: &mut Report) -> (&'static str, Params) {
    let Some(f) = filter else {
        return ("Max", Vec::new());
    };
    let op = match guid(f.value("TypeId").unwrap_or_default()).as_str() {
        "2d467733-1a64-45ad-bcdc-84bf074747e6" => "ChromaKey",
        "93d4169e-5138-403a-b71c-a5a1ab089801" => "ColorChange",
        "01d6d526-9586-44bb-82f4-10abacf58b61" => "Max",
        "43f48bf5-4088-403f-ad7a-d0ff2114ca31" => "IntensityOverlay",
        "7583f7d4-df99-4492-8d10-257c2677ff7b" => "LumaKey",
        "24878b18-14f8-458e-abaa-3a9c9a34931c" => "MaskFill",
        "ace0f097-7982-4edc-b5dd-8989dce60e1d" => "Mask",
        "0c9dfc0b-8e39-4167-8036-79408c6b0b35" => "Darken",
        "1f16d67a-1fff-485c-8e76-27ff7e7d072b" => "ProportionalMix",
        unknown => {
            report.messages.push(format!(
                "Unknown layer mixer {unknown}, approximating with Max"
            ));
            "Max"
        }
    };
    let mut params = Vec::new();
    let id = f.value("InstanceId").map(guid);
    if let Some(settings) = entries(doc, "_layerMixingFilterDataModels")
        .iter()
        .find(|s| s.value("ModuleInstanceId").map(guid) == id)
    {
        for (source, target, max) in [
            ("KeyHue", "key_hue", 360.),
            ("HueTolerance", "hue_tolerance", 180.),
            ("KeySaturation", "key_saturation", 1.),
            ("SaturationTolerance", "saturation_tolerance", 1.),
            ("LowerLimit", "lower", 1.),
            ("UpperLimit", "upper", 1.),
            ("ExcludeZeroValues", "exclude_zero", 0.),
            ("RequiresMixingPartner", "needs_partner", 0.),
        ] {
            let Some(v) = settings.value(source) else {
                continue;
            };
            let value = if max == 0. {
                v.parse().ok().map(Value::Bool)
            } else {
                v.parse::<f32>()
                    .ok()
                    .filter(|n| (0.0..=max).contains(n))
                    .map(Value::Float)
            };
            if let Some(value) = value {
                params.push((Name(target.into()), value))
            } else {
                report
                    .messages
                    .push(format!("{op}: invalid {source} '{v}', using default"))
            }
        }
        if settings.value("TransparentOnZeroBrightness") == Some("false") {
            report
                .messages
                .push("ChromaKey treats dark pixels as transparent".into());
        }
    }
    (op, params)
}
