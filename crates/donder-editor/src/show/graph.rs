use super::*;

impl Show<'_> {
    pub(crate) fn bound(&self, t: &SequenceAutomationTarget) -> Result<Bound> {
        Ok(Bound {
            window: (0., 1.),
            binding: match t {
                SequenceAutomationTarget::ClipParam { clip_id, param } => Binding::ClipParam {
                    clip: self.local(&self.clip(*clip_id)?.name.0),
                    param: Name(param.clone()),
                },
                SequenceAutomationTarget::CompositionNodeParam { node_id, param } => {
                    Binding::NodeParam {
                        node: link(self.id, edit::node(self.node(*node_id)?)),
                        param: Name(param.clone()),
                    }
                }
            },
        })
    }
    pub(super) fn automation(
        &self,
        t: &SequenceAutomationTarget,
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        let (target, placement, param) = match t {
            SequenceAutomationTarget::ClipParam { clip_id, param } => {
                let clip = self.clip(*clip_id)?;
                (clip.target.clone(), clip.placement.clone(), param)
            }
            SequenceAutomationTarget::CompositionNodeParam { param, .. } => (
                self.fixture(1)?,
                Placement::Timed {
                    start: Duration(0),
                    duration: self
                        .length
                        .ok_or_else(|| invalid("Expected a timed sequence"))?,
                },
                param,
            ),
        };
        let name = fresh(&format!("{param}_automation"), |n| {
            self.clips.iter().any(|c| c.name.0 == n)
                || edits
                    .iter()
                    .any(|e| matches!(e,Edit::Insert{item:Item::Clip(c),..} if c.name.0==n))
        });
        edits.push(self.insert(Item::Clip(Clip {
            name: Name(name),
            description: None,
            target,
            placement,
            content: ClipContent::Automation {
                curve: InlineCurve::Curve {
                    points: vec![(0., 0.), (1., 1.)],
                },
                bindings: vec![self.bound(t)?],
            },
        })));
        Ok(())
    }
    fn edge(&self, c: &GraphConnection) -> Result<Edge> {
        let from = link(self.id, edit::node(self.node(c.from_node)?));
        let dest = match (edit::node(self.node(c.to_node)?), &c.input) {
            (MemberRef::Root, None) => MemberRef::Root,
            (MemberRef::Name(n), Some(input)) => MemberRef::Port(n, input.clone()),
            _ => return Err(invalid("Invalid graph destination")),
        };
        Ok(Edge {
            from,
            to: link(self.id, dest),
        })
    }
    fn edge_index(&self, c: &GraphConnection) -> Result<usize> {
        let item = self.edge(c)?;
        self.graph
            .edges
            .iter()
            .position(|e| *e == item)
            .ok_or_else(|| invalid("No matching edge"))
    }
    pub(crate) fn composition(
        &self,
        edit: &CompositionGuiEdit,
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        use CompositionGuiEdit as E;
        match edit {
            E::CreateLayer { name, color } => {
                let y = self
                    .graph
                    .nodes
                    .iter()
                    .map(|node| {
                        let (Node::RootNode { position }
                        | Node::OperatorNode { position, .. }
                        | Node::LayerNode { position, .. }) = node;
                        position.1
                    })
                    .fold(0f32, f32::max)
                    + 150.;
                self.composition(
                    &E::CreateLayerAt {
                        name: name.clone(),
                        color: color.clone(),
                        x: 0.,
                        y,
                    },
                    edits,
                )?;
            }
            E::SetLayerEnabled { id, enabled } => {
                let mut layer = self.layer(*id)?.clone();
                layer.enabled = *enabled;
                edits.push(Edit::Put(
                    self.site(Some(&GuiMember::Layer { id: *id }))?,
                    Item::Layer(layer),
                ));
            }
            E::AddMarkCollections { collections } => {
                for collection in collections {
                    let name = fresh(&collection.name, |s| {
                        self.marks.iter().any(|m| m.name.0 == s)
                            || edits.iter().any(
                                |e| matches!(e,Edit::Insert{item:Item::Marks(m),..}if m.name.0==s),
                            )
                    });
                    let mut times = collection
                        .marks_seconds
                        .iter()
                        .map(|&t| Ok(MarkTime(duration(t)?, Duration(0), None)))
                        .collect::<Result<Vec<_>>>()?;
                    times.sort_by_key(|m| m.0);
                    edits.push(self.insert(Item::Marks(MarkCollection {
                        name: Name(name),
                        color: color(&collection.color)?,
                        description: None,
                        times,
                    })));
                }
            }
            E::AddGraphOperatorNode {
                operator,
                initial_color,
                x,
                y,
            } => {
                let (script, params) = self.initial(operator, true, initial_color)?;
                let name = fresh(&operator.object_key, |n| {
                    self.graph.nodes.iter().any(|v|matches!(v,Node::OperatorNode{name,..} if name.0==n))||
                    edits.iter().any(|e|matches!(e,Edit::Insert{item:Item::Node(Node::OperatorNode{name,..}),..} if name.0==n))
                });
                edits.push(self.insert(Item::Node(Node::OperatorNode {
                    name: Name(name),
                    operator: script,
                    params,
                    position: (*x, *y),
                })));
            }
            E::CreateLayerAt {
                name,
                color: c,
                x,
                y,
            } => {
                let name = fresh(name, |n| {
                    self.layers.iter().any(|l| l.name.0 == n)
                        || edits.iter().any(
                            |e| matches!(e,Edit::Insert{item:Item::Layer(l),..} if l.name.0==n),
                        )
                });
                edits.push(self.insert(Item::Layer(Layer {
                    name: Name(name.clone()),
                    description: None,
                    color: color(c)?,
                    enabled: true,
                })));
                edits.push(self.insert(Item::Node(Node::LayerNode {
                    layer: self.local(&name),
                    position: (*x, *y),
                })));
            }
            E::MoveGraphNodes { positions } => {
                for p in positions {
                    let mut node = self.node(p.node_id)?.clone();
                    let site = Site::member(self.id, Member::Node(edit::node(&node)));
                    let (Node::RootNode { position }
                    | Node::OperatorNode { position, .. }
                    | Node::LayerNode { position, .. }) = &mut node;
                    *position = (p.x, p.y);
                    edits.push(Edit::Put(site, Item::Node(node)));
                }
            }
            E::ConnectGraphNodes { connection } => {
                edits.push(self.insert(Item::Edge(self.edge(connection)?)))
            }
            E::ReconnectGraphEdge {
                previous,
                connection,
            } => {
                let site = Site::member(self.id, Member::Edge(self.edge_index(previous)?));
                edits.push(Edit::Put(site, Item::Edge(self.edge(connection)?)));
            }
            E::DeleteGraphItems {
                move_to_layer,
                node_ids,
                layer_ids,
                edges,
            } => {
                for edge in edges {
                    let i = self.edge_index(edge)?;
                    edits.push(Edit::Remove(Site::member(self.id, Member::Edge(i))));
                }
                for &id in node_ids {
                    edits.push(Edit::Remove(self.site(Some(&GuiMember::Node { id }))?))
                }
                for &id in layer_ids {
                    let site = self.site(Some(&GuiMember::Layer { id }))?;
                    edits.push(if let Some(destination) = move_to_layer {
                        Edit::RemoveLayer {
                            site,
                            move_to: self.layer(*destination)?.name.0.clone(),
                        }
                    } else {
                        Edit::Remove(site)
                    })
                }
            }
        }
        Ok(())
    }
}
