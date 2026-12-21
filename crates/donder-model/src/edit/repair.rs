use super::*;
use transaction::Batch;
mod dependencies;
pub(super) use dependencies::routes;

fn valid(p: &Project, r: &Reference) -> bool {
    let Link { id, member } = &r.link;
    let Some(member) = member else {
        return p.target(*id) == Some(r.kind);
    };
    let Ok(d) = p.get(*id) else { return false };
    match (d,r.kind,member) {
        (Declaration::Layout(l),Target::Fixture,MemberRef::Name(name))=>l.items.iter().any(|x|&members::fixture(x).0==name),
        (Declaration::Controller(c),Target::Controller,MemberRef::Name(name)) if r.site.field==Field::Port=>match &c.protocol{
            Protocol::ArtNet{ports,..}|Protocol::E131{ports,..}=>ports.iter().any(|a|&a.name==name),
            Protocol::Donder{ports,..}=>ports.iter().any(|a|&a.name==name),
        },
        (Declaration::InputDevice(d),Target::Control,MemberRef::Name(name))=>d.controls.iter().any(|c|&members::control(c).0==name),
        (Declaration::Sequence(Sequence{marks,layers,clips,graph,..})|Declaration::Console(Console{marks,layers,clips,graph,..}),kind,m) if *id==r.site.owner=>match (kind,m) {
            (Target::Clip,MemberRef::Name(n))=>clips.iter().any(|c|&c.name.0==n),
            (Target::Layer,MemberRef::Name(n))=>layers.iter().any(|l|&l.name.0==n),
            (Target::Marks,MemberRef::Name(n))=>marks.iter().any(|x|&x.name.0==n),
            (Target::Node,_)|(Target::NodeInput,MemberRef::Root)=>graph.nodes.iter().any(|node|&members::node(node)==m),
            (Target::NodeInput,MemberRef::Port(op,input))=>graph.nodes.iter().any(|node|matches!(node,Node::OperatorNode{name,operator,..} if &name.0==op && p.scripts.get(&operator.id).is_some_and(|def|def.inputs.iter().any(|n|&n.0==input)))),
            _=>false,
        },
        _=>false,
    }
}

impl Batch<'_> {
    fn plan(&mut self, s: &Site, remedy: Remedy, why: &str) -> Result<(), Rejection> {
        if self.explicit(s) {
            return Err(s.reject(format!("Conflicting explicit edit: {why}")));
        }
        self.changes.touched.insert(s.owner);
        self.changes.repairs.push(Repair {
            site: s.clone(),
            remedy,
            reason: why.into(),
        });
        Ok(())
    }
    fn drop_link(&mut self, r: &Reference) -> Result<(), Rejection> {
        let s = &r.site;
        let why = "Referenced target was removed";
        match &s.field {
            Field::Root(i) => {
                self.plan(s, Remedy::Forget, why)?;
                let Declaration::Layout(l) = members::object(self.p, s)? else {
                    return Err(s.reject(why));
                };
                l.root.remove(*i);
            }
            Field::Group(i) => {
                self.plan(s, Remedy::Forget, why)?;
                let (
                    _,
                    Item::Fixture(LayoutItem::Group {
                        name,
                        description,
                        mut members,
                    }),
                ) = members::extract(self.p, s, false)?
                else {
                    return Err(s.reject(why));
                };
                members.remove(*i);
                self.replace(
                    s,
                    Item::Fixture(LayoutItem::Group {
                        name,
                        description,
                        members,
                    }),
                )?;
            }
            Field::Parameter(name, _) => {
                let mut item = members::extract(self.p, s, false)?.1;
                let (params, script) = match &mut item {
                    Item::Clip(Clip {
                        content: ClipContent::Effect { params, effect, .. },
                        ..
                    }) => (params, effect),
                    Item::Node(Node::OperatorNode {
                        params, operator, ..
                    }) => (params, operator),
                    _ => return Err(s.reject(why)),
                };
                let value = params
                    .iter_mut()
                    .find(|(n, _)| n == name)
                    .ok_or_else(|| s.reject(why))?;
                if matches!(value.1, Value::Marks(_)) {
                    self.plan(s, Remedy::Forget, why)?;
                    value.1 = Value::None;
                } else if self
                    .p
                    .scripts
                    .get(&script.id)
                    .and_then(|d| d.parameter(&name.0))
                    .is_some_and(|p| p.default.is_some())
                {
                    self.plan(s, Remedy::Reset, why)?;
                    params.retain(|(n, _)| n != name);
                } else {
                    self.plan(&s.at(Field::Whole), Remedy::Remove, why)?;
                    return self.remove(s);
                }
                self.replace(s, item)?;
            }
            Field::Layout => return Err(s.reject("Project layout is required")),
            _ => {
                let remedy = if matches!(
                    s.member,
                    Member::Binding(..) | Member::Edge(_) | Member::Always(_)
                ) {
                    Remedy::Forget
                } else {
                    Remedy::Remove
                };
                self.plan(&s.at(Field::Whole), remedy, why)?;
                self.remove(s)?;
            }
        }
        Ok(())
    }
}

pub(super) fn resolve(tx: &mut Batch<'_>) -> Result<(), Rejection> {
    // Work in reverse index order. Recompute after a sweep as deleting a
    // dependent may invalidate an edge, action or binding in turn.
    loop {
        let mut pending = BTreeMap::new();
        for (&owner, d) in &tx.p.objects {
            if !tx.structural && !tx.changes.touched.contains(&owner) {
                continue;
            }
            for r in references(owner, d) {
                if valid(tx.p, &r) {
                    continue;
                }
                let key = match r.site.field {
                    Field::Root(_) | Field::Group(_) => r.site.clone(),
                    _ => r.site.at(Field::Whole),
                };
                pending.insert(key, r);
            }
        }
        if pending.is_empty() {
            break;
        }
        for r in pending.into_values().rev() {
            tx.drop_link(&r)?;
        }
    }
    dependencies::resolve(tx)
}
