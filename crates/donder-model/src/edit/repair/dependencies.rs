use super::*;
use crate::data::Member as LayoutMember;

pub(in crate::edit) fn routes(
    tx: &mut Batch<'_>,
    geo: &crate::geometry::Geometry,
) -> Result<(), Rejection> {
    loop {
        let mut limit = None;
        let Err(problem) = tx.p.route_limits(geo, &mut limit) else {
            return Ok(());
        };
        let Some((index, count)) = limit else {
            return Err(tx.problem(problem));
        };
        let site = Site::member(tx.p.root, Member::Route(index));
        if tx.explicit(&site) {
            return Err(tx.problem(problem));
        }
        if count == 0 {
            tx.plan(&site, Remedy::Remove, &problem.message)?;
            tx.remove(&site)?;
        } else {
            tx.plan(&site.at(Field::Pixels), Remedy::Shrink, &problem.message)?;
            let Declaration::Project(p) = members::object(tx.p, &site)? else {
                return Err(site.reject("Expected root"));
            };
            let span = &mut p.routes[index].pixels;
            *span = Some(PixelSpan {
                start: span.as_ref().map_or(0, |s| s.start),
                count: count as i64,
            });
        }
    }
}

fn layout(tx: &mut Batch<'_>) -> Result<(), Rejection> {
    let id =
        tx.p.settings()
            .map_err(|e| Site::object(e.owner).reject(e.message))?
            .layout
            .id;
    let site = Site::object(id);
    let layout = tx.p.layout().map_err(|e| site.reject(e.message))?;
    let mut listed: BTreeSet<_> = layout.root.iter().collect();
    let mut sizes = BTreeMap::new();
    let mut updates = Vec::new();
    let definitions: BTreeMap<_, _> = layout
        .items
        .iter()
        .filter_map(|item| match item {
            LayoutItem::Fixture {
                name, definition, ..
            } => Some((name, definition.id)),
            _ => None,
        })
        .collect();
    for item in &layout.items {
        let LayoutItem::Group { name, members, .. } = item else {
            continue;
        };
        for (i, m) in members.iter().enumerate().rev() {
            match m {
                LayoutMember::Name(n) => {
                    listed.insert(n);
                }
                LayoutMember::Slice(slice) => {
                    let Some(&def) = definitions.get(&slice.fixture) else {
                        continue;
                    };
                    let n = if let Some(n) = sizes.get(&def) {
                        *n
                    } else {
                        let n = tx.p.fixture_size(def).map_err(|e| site.reject(e.message))? as i64;
                        sizes.insert(def, n);
                        n
                    };
                    let count = n.saturating_sub(slice.start);
                    if count > 0 {
                        listed.insert(&slice.fixture);
                    }
                    if slice.count > count {
                        updates.push((name.clone(), i, count));
                    }
                }
            }
        }
    }
    let orphans = layout
        .items
        .iter()
        .map(members::fixture)
        .filter(|n| !listed.contains(n))
        .cloned()
        .collect::<Vec<_>>();
    for (name, i, count) in updates {
        let s = Site::member(id, Member::Fixture(name.0.clone())).at(Field::Group(i));
        tx.plan(
            &s,
            if count > 0 {
                Remedy::Shrink
            } else {
                Remedy::Remove
            },
            "Fixture slice no longer fits",
        )?;
        let Declaration::Layout(l) = members::object(tx.p, &s)? else {
            return Err(s.reject("Expected layout"));
        };
        let Some(LayoutItem::Group { members, .. }) =
            l.items.iter_mut().find(|x| members::fixture(x) == &name)
        else {
            return Err(s.reject("Expected group"));
        };
        if count <= 0 {
            members.remove(i);
        } else if let LayoutMember::Slice(slice) = &mut members[i] {
            slice.count = count;
        }
    }
    if !orphans.is_empty() {
        if tx.explicit(&site.at(Field::Layout)) {
            return Err(site.reject("An item needs a layout parent"));
        }
        let Declaration::Layout(l) = members::object(tx.p, &site)? else {
            return Err(site.reject("Expected layout"));
        };
        l.root.extend(orphans);
        tx.changes.touched.insert(id);
    }
    Ok(())
}

pub(super) fn resolve(tx: &mut Batch<'_>) -> Result<(), Rejection> {
    if tx.structural {
        layout(tx)?;
    }
    let mut removals = BTreeMap::new();
    let mut played = Vec::new();
    for (&id, d) in &tx.p.objects {
        if !tx.changes.touched.contains(&id) && !tx.structural {
            continue;
        }
        let (Declaration::Sequence(Sequence { clips, graph, .. })
        | Declaration::Console(Console { clips, graph, .. })) = d.as_ref()
        else {
            continue;
        };
        let compatible = |link: &Link, params: &Params, name: &Name| {
            tx.p.scripts
                .get(&link.id)
                .is_some_and(|def| def.check_driver(params, name).is_ok())
        };
        let driven = |binding: &Binding, live: bool| {
            match binding{
            Binding::ClipParam{clip,param}=>clips.iter().find(|c|Some(c.name.0.as_str())==clip.name()).is_some_and(|c|
                matches!(&c.content,ClipContent::Effect{effect,params,..} if compatible(effect,params,param))
                && matches!(c.placement,Placement::Played{..})==live),
            Binding::NodeParam{node,param}=>graph.nodes.iter().any(|n|matches!(n,Node::OperatorNode{name,operator,params,..} if Some(name.0.as_str())==node.name() && compatible(operator,params,param))),
        }
        };
        // Operator parameters can be controlled from both the timeline and
        // events. Clip placement already separates these cases for effects.
        let mut timed = BTreeMap::<_, Vec<Site>>::new();
        for c in clips {
            if let ClipContent::Automation { bindings, .. } = &c.content {
                for (i, b) in bindings.iter().enumerate() {
                    let site = Site::member(id, Member::Binding(c.name.0.clone(), i));
                    if !driven(&b.binding, false) {
                        removals.insert(site, "Parameter cannot follow automation");
                    } else if let Binding::NodeParam { node, param } = &b.binding
                        && matches!(d.as_ref(), Declaration::Console(_))
                    {
                        timed.entry((node, param)).or_default().push(site);
                    }
                }
            }
            if let ClipContent::Effect { effect, params, .. } = &c.content
                && let Placement::Played { values } = &c.placement
            {
                for (i, v) in values.iter().enumerate().rev() {
                    if !compatible(effect, params, &v.param) {
                        played.push((Site::member(id, Member::Clip(c.name.0.clone())), i));
                    }
                }
            }
        }
        if let Declaration::Console(c) = d.as_ref() {
            let axis = |link: &Link| matches!(tx.p.get(link.id),Ok(Declaration::InputDevice(d)) if d.controls.iter().any(|v|matches!(v,InputControl::Axis{name,..} if Some(name.0.as_str())==link.name())));
            for (i, e) in c.events.iter().enumerate() {
                if axis(&e.control) != matches!(e.happening, Happening::Move) {
                    removals.insert(
                        Site::member(id, Member::Event(i)),
                        "Control no longer supports this event",
                    );
                    continue;
                }
                for (j, a) in e.actions.iter().enumerate() {
                    let valid = match a {
                        Action::Set { param, .. } => {
                            if let Binding::NodeParam { node, param: name } = param
                                && let Some(bindings) = timed.get(&(node, name))
                            {
                                let action = Site::member(id, Member::Action(i, j));
                                if tx.explicit(&action) {
                                    // plan() rejects a simultaneous explicit
                                    // automation edit, including a whole clip.
                                    for binding in bindings {
                                        removals.insert(binding.clone(), "Set replaces automation");
                                    }
                                } else if bindings.iter().any(|b| tx.explicit(b)) {
                                    removals.insert(action, "Automation replaces Set");
                                }
                            }
                            driven(param, true)
                        }
                        Action::Play {
                            length:
                                PlayLength::Scaled {
                                    by: LengthSource::Axis { control },
                                    ..
                                },
                            ..
                        } => axis(control),
                        _ => true,
                    };
                    if !valid {
                        removals.insert(
                            Site::member(id, Member::Action(i, j)),
                            "Action source is no longer compatible",
                        );
                    }
                }
            }
        }
    }
    for (s, i) in played {
        tx.plan(
            &s.at(Field::Played(i)),
            Remedy::Remove,
            "Parameter cannot follow a played value",
        )?;
        let (_, Item::Clip(mut clip)) = members::extract(tx.p, &s, false)? else {
            return Err(s.reject("Expected clip"));
        };
        if let Placement::Played { values } = &mut clip.placement {
            values.remove(i);
        }
        tx.replace(&s, Item::Clip(clip))?;
    }
    for (s, why) in removals.into_iter().rev() {
        tx.plan(&s, Remedy::Remove, why)?;
        tx.remove(&s)?;
    }
    Ok(())
}
