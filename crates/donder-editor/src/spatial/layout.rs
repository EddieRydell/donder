use super::*;
use d::{Layout, LayoutItem as ItemData, Member};

fn item_name(item: &ItemData) -> &str {
    match item {
        ItemData::Group { name, .. } | ItemData::Fixture { name, .. } => &name.0,
    }
}
pub(super) fn fixtures(
    session: &ProjectSession,
    layout: &Layout,
) -> Result<(Vec<GuiLayoutFixture>, Vec<usize>)> {
    let ids: BTreeMap<_, _> = layout
        .items
        .iter()
        .enumerate()
        .map(|(i, v)| (item_name(v), i + 1))
        .collect();
    let lookup = |n: &Name| {
        ids.get(n.0.as_str())
            .copied()
            .ok_or_else(|| invalid("Unknown layout member"))
    };
    let root = layout.root.iter().map(lookup).collect::<Result<_>>()?;
    let mut result = vec![];
    for (i, item) in layout.items.iter().enumerate() {
        let (description, kind) = match item {
            ItemData::Fixture {
                description,
                definition,
                transform,
                ..
            } => (
                description,
                GuiLayoutKind::Fixture {
                    definition: reference(session, definition.id)?,
                    transform: Transform::read(transform),
                },
            ),
            ItemData::Group {
                description,
                members,
                ..
            } => {
                let members = members
                    .iter()
                    .map(|item| {
                        Ok(match item {
                            Member::Name(n) => GuiGroupMember::Item { id: lookup(n)? },
                            Member::Slice(slice) => GuiGroupMember::Slice {
                                fixture: lookup(&slice.fixture)?,
                                start: slice.start as usize,
                                count: slice.count as usize,
                            },
                        })
                    })
                    .collect::<Result<_>>()?;
                (description, GuiLayoutKind::Group { members })
            }
        };
        result.push(GuiLayoutFixture {
            id: i + 1,
            name: item_name(item).to_owned(),
            description: description.clone(),
            kind,
        })
    }
    Ok((result, root))
}
pub(super) fn view(session: &ProjectSession, id: Id) -> Result<LayoutGuiDocument> {
    let Declaration::Layout(layout) = object(session, id)? else {
        return Err(invalid("Expected layout"));
    };
    let (fixtures, root) = fixtures(session, layout)?;
    let owners: Vec<_> = fixtures
        .iter()
        .filter(|f| matches!(f.kind, GuiLayoutKind::Fixture { .. }))
        .map(|f| f.id)
        .collect();
    let geo = session.project.layout_geometry(id).map_err(problem)?;
    // Group slices can overlap each other and whole fixtures. The same
    // physical target expansion serves both the tree and the compiler.
    let target_pixel_counts = fixtures
        .iter()
        .map(|f| geo.targets[&f.name].iter().map(Vec::len).sum())
        .collect();
    let pixels = geo
        .pixels
        .into_iter()
        .zip(geo.diameters)
        .map(|(p, diameter)| SpatialRenderPixel {
            index: p.local as usize,
            owner: owners[p.fixture as usize],
            position: Point3Meters::read(
                p.position
                    .map(|v| f64::from(v.get().expect("validated coordinates")))
                    .into(),
            ),
            diameter_meters: diameter.into(),
        })
        .collect();
    let available_fixtures = session
        .project
        .objects
        .iter()
        .filter(|(_, v)| matches!(v.as_ref(), Declaration::FixtureDefinition(_)))
        .map(|(&id, _)| reference(session, id))
        .collect::<Result<_>>()?;
    let source_ref = reference(session, id)?;
    Ok(LayoutGuiDocument {
        name: source_ref.object_key.clone(),
        source_ref,
        fixtures,
        root,
        description: layout.description.clone(),
        available_fixtures,
        target_pixel_counts,
        render_plan: SpatialRenderPlan::new(pixels),
    })
}
impl GuiGroupMember {
    fn target(&self) -> usize {
        match *self {
            Self::Item { id } => id,
            Self::Slice { fixture, .. } => fixture,
        }
    }
    fn remapped(&self, ids: &BTreeMap<usize, usize>) -> Self {
        match *self {
            Self::Item { id } => Self::Item { id: ids[&id] },
            Self::Slice {
                fixture,
                start,
                count,
            } => Self::Slice {
                fixture: ids[&fixture],
                start,
                count,
            },
        }
    }
}

type Rows = Vec<GuiLayoutFixture>;
struct Tree {
    items: Rows,
    root: Vec<usize>,
}
impl Tree {
    fn item(&self, id: usize) -> Result<&GuiLayoutFixture> {
        self.items
            .iter()
            .find(|v| v.id == id)
            .ok_or_else(|| invalid("Unknown layout ID"))
    }
    fn members(
        &mut self,
        parent: Option<usize>,
        change: impl FnOnce(&mut Vec<GuiGroupMember>) -> Result<()>,
    ) -> Result<()> {
        if let Some(parent) = parent {
            let Some(GuiLayoutFixture {
                kind: GuiLayoutKind::Group { members },
                ..
            }) = self.items.iter_mut().find(|v| v.id == parent)
            else {
                return Err(invalid("Expected a group"));
            };
            change(members)
        } else {
            let mut root = self
                .root
                .iter()
                .map(|&id| GuiGroupMember::Item { id })
                .collect();
            change(&mut root)?;
            self.root = root.iter().map(GuiGroupMember::target).collect();
            Ok(())
        }
    }
    fn add(&mut self, id: usize, parent: Option<usize>, before: Option<usize>) -> Result<()> {
        self.item(id)?;
        self.members(parent, |members| {
            let index = if let Some(to) = before {
                members
                    .iter()
                    .position(|m| m == &GuiGroupMember::Item { id: to })
                    .ok_or_else(|| invalid("Unknown insertion point"))?
            } else {
                members.len()
            };
            members.insert(index, GuiGroupMember::Item { id });
            Ok(())
        })
    }
    fn detach(&mut self, id: usize, from: Option<usize>) -> Result<()> {
        self.members(from, |members| {
            let index = members
                .iter()
                .position(|m| m == &GuiGroupMember::Item { id })
                .ok_or_else(|| invalid("Item is not a member"))?;
            members.remove(index);
            Ok(())
        })
    }
    fn promote(&mut self, id: usize) {
        let grouped = self.items.iter().any(|v| match &v.kind {
            GuiLayoutKind::Fixture { .. } => false,
            GuiLayoutKind::Group { members } => members.iter().any(|m| m.target() == id),
        });
        if !self.root.contains(&id) && !grouped {
            self.root.push(id);
        }
    }
    fn remove(&mut self, ids: Vec<usize>) -> Result<()> {
        let mut freed = BTreeSet::new();
        for &id in &ids {
            if let GuiLayoutKind::Group { members } = &self.item(id)?.kind {
                freed.extend(members.iter().map(GuiGroupMember::target))
            }
        }
        self.root.retain(|id| !ids.contains(id));
        self.items.retain(|v| !ids.contains(&v.id));
        for item in &mut self.items {
            if let GuiLayoutKind::Group { members } = &mut item.kind {
                members.retain(|m| !ids.contains(&m.target()))
            }
        }
        for id in freed {
            if !ids.contains(&id) {
                self.promote(id)
            }
        }
        Ok(())
    }
    fn repeat(
        &mut self,
        ids: Vec<usize>,
        offsets: Vec<Point3Meters>,
        session: &mut ProjectSession,
        batch: &mut Vec<Edit>,
    ) -> Result<()> {
        if ids.is_empty() || offsets.is_empty() {
            return Err(invalid("Choose items and offsets"));
        }
        if ids.len().saturating_mul(offsets.len()) > 1_000 {
            return Err(invalid(
                "Repeat creates at most 1,000 selected-object copies",
            ));
        }
        let mut selected = BTreeSet::new();
        let mut work = ids;
        while let Some(id) = work.pop() {
            if selected.insert(id)
                && let GuiLayoutKind::Group { members } = &self.item(id)?.kind
            {
                work.extend(members.iter().map(GuiGroupMember::target))
            }
        }
        let original = self.items.len();
        let mut mappings = vec![];
        for delta in offsets {
            let remap: BTreeMap<_, _> = selected
                .iter()
                .enumerate()
                .map(|(i, &old)| (old, self.items.len() + i + 1))
                .collect();
            let mut added = vec![];
            for row in &self.items[..original] {
                if let Some(&new) = remap.get(&row.id) {
                    let mut copy = row.clone();
                    copy.id = new;
                    copy.name.push_str("_copy");
                    match &mut copy.kind {
                        GuiLayoutKind::Fixture {
                            transform,
                            definition,
                        } => {
                            // Each repeat owns editable shape data, even when several
                            // original placements share a reusable definition.
                            let source = session
                                .find_address(&definition.path, &definition.object_key)
                                .ok_or_else(|| invalid("Unknown fixture definition"))?;
                            let Declaration::FixtureDefinition(value) = object(session, source)?
                            else {
                                return Err(invalid("Expected fixture definition"));
                            };
                            let shape_data = value.clone();
                            *definition =
                                create_definition(session, batch, &copy.name, shape_data)?;
                            transform.position =
                                Point3Meters::read(transform.position.vec() + delta.vec())
                        }
                        GuiLayoutKind::Group { members } => {
                            *members = members.iter().map(|m| m.remapped(&remap)).collect()
                        }
                    }
                    added.push(copy)
                }
            }
            mappings.push(remap);
            self.items.extend(added)
        }
        // Original occurrences keep their order. Insert siblings next to
        // each one without changing the IDs of other placements.
        for row in &mut self.items[..original] {
            if !selected.contains(&row.id)
                && let GuiLayoutKind::Group { members } = &mut row.kind
            {
                for member in std::mem::take(members) {
                    members.push(member.clone());
                    if selected.contains(&member.target()) {
                        members.extend(mappings.iter().map(|m| member.remapped(m)));
                    }
                }
            }
        }
        for old in std::mem::take(&mut self.root) {
            self.root.push(old);
            self.root
                .extend(mappings.iter().filter_map(|m| m.get(&old).copied()));
        }
        Ok(())
    }
    fn write(
        self,
        session: &ProjectSession,
        id: Id,
        old: &Layout,
        batch: &mut Vec<Edit>,
    ) -> Result<()> {
        let mut names = BTreeMap::new();
        let mut used = BTreeSet::new();
        for f in &self.items {
            if f.id == 0 || names.contains_key(&f.id) {
                return Err(invalid("Invalid or duplicate layout identifier"));
            }
            let next = name(&f.name, &mut used)?;
            if let Some(row) = old.items.get(f.id - 1)
                && item_name(row) != next.0
            {
                batch.push(Edit::Rename(
                    Site::member(id, SiteMember::Fixture(item_name(row).to_owned())),
                    next.0.clone(),
                ));
            }
            names.insert(f.id, next);
        }
        let resolve = |id| {
            names
                .get(&id)
                .cloned()
                .ok_or_else(|| invalid("Unknown fixture or group"))
        };
        let mut items = vec![];
        for f in self.items {
            let name = resolve(f.id)?;
            let description = f.description;
            let row = match f.kind {
                GuiLayoutKind::Fixture {
                    definition,
                    transform,
                } => {
                    let owner = session
                        .find_address(&definition.path, &definition.object_key)
                        .ok_or_else(|| invalid("Unknown fixture definition"))?;
                    // An address reserved for creation is not in the admitted project until apply.
                    let creating = batch.iter().any(|edit| {
                        matches!(
                            edit, Edit::Insert {
                                owner: key,
                                item: Item::Object(Declaration::FixtureDefinition(_)),
                                ..
                            } if *key == owner
                        )
                    });
                    if !creating && session.project.target(owner) != Some(Target::FixtureDefinition)
                    {
                        return Err(invalid("Expected a fixture definition"));
                    }
                    ItemData::Fixture {
                        name,
                        description,
                        definition: d::Link {
                            id: owner,
                            member: None,
                        },
                        transform: transform.typed()?,
                    }
                }
                GuiLayoutKind::Group { members } => {
                    let members = members
                        .into_iter()
                        .map(|m| {
                            Ok(match m {
                                GuiGroupMember::Item { id } => Member::Name(resolve(id)?),
                                GuiGroupMember::Slice {
                                    fixture,
                                    start,
                                    count,
                                } => Member::Slice(d::Slice {
                                    fixture: resolve(fixture)?,
                                    start: start as i64,
                                    count: count as i64,
                                }),
                            })
                        })
                        .collect::<Result<_>>()?;
                    ItemData::Group {
                        name,
                        description,
                        members,
                    }
                }
            };
            items.push(row);
        }
        let root = self.root.into_iter().map(resolve).collect::<Result<_>>()?;
        let layout = Layout {
            description: old.description.clone(),
            root,
            items,
        };
        batch.push(Edit::Put(
            Site::object(id),
            Item::Object(Declaration::Layout(layout)),
        ));
        Ok(())
    }
}

fn create_definition(
    session: &mut ProjectSession,
    batch: &mut Vec<Edit>,
    name: &str,
    value: d::FixtureDefinition,
) -> Result<Reference> {
    let path_for = |n: &str| format!("fixtures/{n}.data.donder");
    let object_key = fresh(name, |n| {
        !donder_project_io::analysis::valid_name(n)
            || session.document_id(&path_for(n)).is_some()
            || session.find(Target::FixtureDefinition, n).is_some()
    });
    let path = path_for(&object_key);
    let doc = session.create_document(path.clone())?;
    let owner = session.reserve(doc, object_key.clone(), Target::FixtureDefinition)?;
    batch.push(Edit::Insert {
        owner,
        index: None,
        item: Item::Object(Declaration::FixtureDefinition(value)),
    });
    Ok(Reference { path, object_key })
}

pub(super) fn apply(session: &mut ProjectSession, id: Id, edit: LayoutGuiEdit) -> Result<Changes> {
    let Declaration::Layout(layout) = object(session, id)? else {
        return Err(invalid("Expected layout"));
    };
    let (items, root) = fixtures(session, layout)?;
    let mut tree = Tree { items, root };
    let mut batch = vec![];
    match edit {
        LayoutGuiEdit::SetFixtures { fixtures, root } => {
            tree = Tree {
                items: fixtures,
                root,
            }
        }
        LayoutGuiEdit::RemoveItems { ids } => tree.remove(ids)?,
        LayoutGuiEdit::RepeatFixtures { ids, offsets } => {
            tree.repeat(ids, offsets, session, &mut batch)?
        }
        LayoutGuiEdit::AddMember { id, to, before } => tree.add(id, to, before)?,
        LayoutGuiEdit::RemoveMember { id, from } => {
            tree.detach(id, from)?;
            tree.promote(id)
        }
        LayoutGuiEdit::MoveMember {
            id,
            from,
            to,
            before,
        } => {
            tree.detach(id, from)?;
            tree.add(id, to, before)?
        }
        LayoutGuiEdit::AddDefinition {
            name,
            parent,
            transform,
        } => {
            if name.trim().is_empty() {
                return Err(invalid("Enter a fixture name"));
            }
            let definition = create_definition(
                session,
                &mut batch,
                &name,
                d::FixtureDefinition {
                    description: None,
                    shapes: vec![],
                },
            )?;
            let item = tree.items.len() + 1;
            tree.items.push(GuiLayoutFixture {
                id: item,
                name,
                description: None,
                kind: GuiLayoutKind::Fixture {
                    definition,
                    transform,
                },
            });
            tree.add(item, parent, None)?;
        }
    }
    let Declaration::Layout(old) = object(session, id)? else {
        return Err(invalid("Expected layout"));
    };
    tree.write(session, id, old, &mut batch)?;
    session.apply(&batch)
}
