//! Fixture and layout views. Ordinals are one-based, local to the workspace
//! revision. The ordered samples and transforms come from model geometry.
use crate::{
    Workspace,
    dto::{GuiEdit, GuiField, GuiMember, GuiSite, Reference},
    fresh,
    show::{Result, invalid},
};
use donder_model::{
    data::{self as d, Declaration, Id, Name, Target},
    edit::{Changes, Edit, Item, Member as SiteMember, Site},
};
use donder_project_io::{ProjectSession, SaveError};
use glam::DVec3;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeMap, BTreeSet};

mod fixture;
mod layout;
#[cfg(test)]
mod tests;

macro_rules! dto {
    ($(struct $ty:ident{$($name:ident:$field:ty),* $(,)?})*)=>{
        $(
            #[derive(Debug,Clone,PartialEq,Serialize,Deserialize,Type)]
            #[serde(rename_all="camelCase")]
            pub struct $ty {$(pub $name:$field),*}
        )*
    }
}
dto! {
    struct Point3Meters{x_meters:f64,y_meters:f64,z_meters:f64}
    struct Rotation{x_degrees:f32,y_degrees:f32,z_degrees:f32}
    struct Scale{x:f32,y:f32,z:f32}
    struct Transform{position:Point3Meters,rotation:Rotation,scale:Scale}
    struct GuiFixtureElement{id:usize,name:String,shape:GuiFixtureShape,transform:Transform,diameter_meters:f64,reverse:bool}
    struct GuiFixtureHandle{element:usize,index:usize,position:Point3Meters}
    struct SpatialRenderPixel{owner:usize,index:usize,position:Point3Meters,diameter_meters:f64}
    struct GeometryRenderBounds{min_x_meters:f64,min_y_meters:f64,max_x_meters:f64,max_y_meters:f64}
    struct SpatialRenderPlan{pixels:Vec<SpatialRenderPixel>,bounds:GeometryRenderBounds}
    struct FixtureGuiDocument{source_ref:Reference,name:String,description:Option<String>,elements:Vec<GuiFixtureElement>,handles:Vec<GuiFixtureHandle>,render_plan:SpatialRenderPlan}
    struct GuiLayoutFixture{id:usize,name:String,description:Option<String>,kind:GuiLayoutKind}
    struct LayoutGuiDocument{source_ref:Reference,name:String,description:Option<String>,fixtures:Vec<GuiLayoutFixture>,root:Vec<usize>,available_fixtures:Vec<Reference>,target_pixel_counts:Vec<usize>,render_plan:SpatialRenderPlan}
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum GuiGridAxis {
    Rows,
    Columns,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum GuiGridCorner {
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum GuiFixtureShape {
    Pixel,
    Line {
        length: f32,
        count: usize,
    },
    Polyline {
        points: Vec<Point3Meters>,
        count: usize,
    },
    Arc {
        radius: f32,
        start_degrees: f32,
        sweep_degrees: f32,
        count: usize,
        closed: bool,
    },
    Grid {
        width: f32,
        height: f32,
        columns: usize,
        rows: usize,
        axis: GuiGridAxis,
        corner: GuiGridCorner,
        serpentine: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum GuiLayoutKind {
    Fixture {
        definition: Reference,
        transform: Transform,
    },
    Group {
        members: Vec<GuiGroupMember>,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum GuiGroupMember {
    Item {
        id: usize,
    },
    Slice {
        fixture: usize,
        start: usize,
        count: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum FixtureGuiEdit {
    SetElements {
        elements: Vec<GuiFixtureElement>,
    },
    ConvertToPixels {
        id: usize,
    },
    MoveHandle {
        id: usize,
        index: usize,
        position: Point3Meters,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum LayoutGuiEdit {
    SetFixtures {
        fixtures: Vec<GuiLayoutFixture>,
        root: Vec<usize>,
    },
    RemoveItems {
        ids: Vec<usize>,
    },
    RepeatFixtures {
        ids: Vec<usize>,
        offsets: Vec<Point3Meters>,
    },
    AddDefinition {
        name: String,
        parent: Option<usize>,
        transform: Transform,
    },
    AddMember {
        id: usize,
        to: Option<usize>,
        before: Option<usize>,
    },
    MoveMember {
        id: usize,
        from: Option<usize>,
        to: Option<usize>,
        before: Option<usize>,
    },
    RemoveMember {
        id: usize,
        from: Option<usize>,
    },
}

impl Workspace {
    pub(crate) fn layout(&self, id: Id) -> Result<LayoutGuiDocument> {
        layout::view(self.session(), id)
    }
    pub(crate) fn fixture(&self, id: Id) -> Result<FixtureGuiDocument> {
        fixture::view(self.session(), id)
    }
}

/// Apply to the one candidate supplied by Workspace::propose.
pub(crate) fn fixture_edit(
    session: &mut ProjectSession,
    id: Id,
    edit: FixtureGuiEdit,
) -> Result<Changes> {
    fixture::apply(session, id, edit)
}
pub(crate) fn layout_edit(
    session: &mut ProjectSession,
    id: Id,
    edit: LayoutGuiEdit,
) -> Result<Changes> {
    layout::apply(session, id, edit)
}

/// Spatial forms submit complete vectors. Highlight a field only when the
/// rejected change identifies one row and one control in the visible draft.
pub(crate) fn problem_site(session: &ProjectSession, id: Id, edits: &[GuiEdit]) -> Option<GuiSite> {
    let mut site = None;
    let mut record = |member, field| {
        if site.is_some() {
            return None;
        }
        site = Some(GuiSite {
            object: None,
            member,
            field,
        });
        Some(())
    };
    match (edits, object(session, id).ok()?) {
        (
            [
                GuiEdit::Layout {
                    edit: LayoutGuiEdit::AddDefinition { .. },
                },
            ],
            Declaration::Layout(_),
        ) => record(None, GuiField::Definition)?,
        (
            [
                GuiEdit::Layout {
                    edit: LayoutGuiEdit::SetFixtures { fixtures, root },
                },
            ],
            Declaration::Layout(layout),
        ) => {
            let (previous, original) = layout::fixtures(session, layout).ok()?;
            if fixtures.len() != previous.len() || *root != original {
                return None;
            }
            for row in fixtures {
                let old = previous.get(row.id.checked_sub(1)?)?;
                let member = || Some(GuiMember::LayoutItem { id: row.id });
                if old.name != row.name {
                    record(member(), GuiField::Name)?;
                }
                if old.description != row.description {
                    record(member(), GuiField::Description)?;
                }
                if old.kind != row.kind {
                    match (&old.kind, &row.kind) {
                        (
                            GuiLayoutKind::Fixture { definition: a, .. },
                            GuiLayoutKind::Fixture { definition: b, .. },
                        ) if a == b => record(member(), GuiField::Placement)?,
                        _ => return None,
                    }
                }
            }
        }
        (
            [
                GuiEdit::Fixture {
                    edit: FixtureGuiEdit::SetElements { elements },
                },
            ],
            Declaration::FixtureDefinition(def),
        ) => {
            if elements.len() != def.shapes.len() {
                return None;
            }
            for row in elements {
                let old = def.shapes.get(row.id.checked_sub(1)?)?;
                if row.name != old.name.0 {
                    record(Some(GuiMember::Shape { id: row.id }), GuiField::Name)?;
                }
            }
        }
        _ => return None,
    }
    site
}

fn object(session: &ProjectSession, id: Id) -> Result<&Declaration> {
    session.project.get(id).map_err(problem)
}
fn problem(e: donder_model::Problem) -> SaveError {
    invalid(e.message)
}
fn reference(session: &ProjectSession, id: Id) -> Result<Reference> {
    let doc = session
        .owner(id)
        .and_then(|d| session.document(d))
        .ok_or_else(|| invalid("Missing document owner"))?;
    let object_key = session
        .project
        .names
        .get(&id)
        .ok_or_else(|| invalid("Missing declaration name"))?
        .clone();
    Ok(Reference {
        path: doc.path.clone(),
        object_key,
    })
}
type Point = (d::Distance, d::Distance, d::Distance);
fn distance(m: f64) -> Result<d::Distance> {
    if !(-2147.0..=2147.0).contains(&m) {
        return Err(invalid("Distance must be finite and within 2147 m"));
    }
    Ok(d::Distance((m * 1e6).round() as i64))
}
fn meters(d: d::Distance) -> f64 {
    d.0 as f64 / 1e6
}
impl Point3Meters {
    fn vec(&self) -> DVec3 {
        DVec3::new(self.x_meters, self.y_meters, self.z_meters)
    }
    fn read(v: DVec3) -> Self {
        Self {
            x_meters: v.x,
            y_meters: v.y,
            z_meters: v.z,
        }
    }
    fn point(&self) -> Result<Point> {
        Ok((
            distance(self.x_meters)?,
            distance(self.y_meters)?,
            distance(self.z_meters)?,
        ))
    }
    fn from_point(p: Point) -> Self {
        Self {
            x_meters: meters(p.0),
            y_meters: meters(p.1),
            z_meters: meters(p.2),
        }
    }
}
impl Transform {
    fn read(value: &d::Transform) -> Self {
        let (x_degrees, y_degrees, z_degrees) = value.rotation;
        let (x, y, z) = value.scale;
        Self {
            position: Point3Meters::from_point(value.position),
            rotation: Rotation {
                x_degrees,
                y_degrees,
                z_degrees,
            },
            scale: Scale { x, y, z },
        }
    }
    fn typed(&self) -> Result<d::Transform> {
        Ok(d::Transform {
            position: self.position.point()?,
            rotation: (
                self.rotation.x_degrees,
                self.rotation.y_degrees,
                self.rotation.z_degrees,
            ),
            scale: (self.scale.x, self.scale.y, self.scale.z),
        })
    }
}
impl SpatialRenderPlan {
    fn new(pixels: Vec<SpatialRenderPixel>) -> Self {
        let (mut lo, mut hi) = (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY));
        for p in &pixels {
            let r = DVec3::splat(p.diameter_meters * 0.5);
            lo = lo.min(p.position.vec() - r);
            hi = hi.max(p.position.vec() + r);
        }
        if pixels.is_empty() {
            lo = DVec3::splat(-0.5);
            hi = -lo
        }
        Self {
            pixels,
            bounds: GeometryRenderBounds {
                min_x_meters: lo.x,
                min_y_meters: lo.y,
                max_x_meters: hi.x,
                max_y_meters: hi.y,
            },
        }
    }
}
fn name(text: &str, used: &mut BTreeSet<String>) -> Result<Name> {
    if text.trim().is_empty() {
        return Err(invalid("An item needs a name"));
    }
    let value = fresh(text, |s| {
        used.contains(s) || !donder_project_io::analysis::valid_name(s)
    });
    used.insert(value.clone());
    Ok(Name(value))
}
