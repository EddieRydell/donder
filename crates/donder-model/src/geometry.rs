//! Resolve authored geometry once, in physical placement and wiring order.
use crate::{
    Problem, Project,
    data::{
        Declaration, Distance, FixtureDefinition, Geometry as ShapeGeometry, GridAxis, GridCorner,
        Id, LayoutItem, Member, Transform,
    },
};
use donder_ir::Pixel;
use donder_values::Number;
use glam::{DAffine3, DMat3, DVec3};
use std::collections::{BTreeMap, BTreeSet};

/// Each fixture has one contiguous physical run. A target is an ordered
/// list of members, with each member addressing pixels of one fixture.
#[derive(Clone, Debug)]
pub struct Geometry {
    pub pixels: Vec<Pixel>,
    /// Visual pixel diameters in meters, in the same order as pixels.
    pub diameters: Vec<f32>,
    pub fixtures: Vec<String>,
    pub targets: BTreeMap<String, Vec<Vec<usize>>>,
}

type Result<T> = std::result::Result<T, Problem>;
const MAX_COUNT: usize = 1_000_000;
type Point = (Distance, Distance, Distance);

fn meters(id: Id, (x, y, z): Point) -> Result<DVec3> {
    if [x, y, z].iter().any(|d| d.0.unsigned_abs() > 2_147_000_000) {
        return Err(Problem::new(id, "A coordinate exceeds 2147 meters"));
    }
    Ok(DVec3::new(x.0 as f64, y.0 as f64, z.0 as f64) / 1_000_000.)
}

/// World transform for the shape and fixture tools as well as playback.
pub fn transform(id: Id, t: &Transform) -> Result<DAffine3> {
    let (rx, ry, rz) = t.rotation;
    let (sx, sy, sz) = t.scale;
    if ![rx, ry, rz, sx, sy, sz].into_iter().all(f32::is_finite) {
        return Err(Problem::new(
            id,
            "A transform needs finite angles and scale",
        ));
    }
    let matrix = DMat3::from_rotation_z(f64::from(rz).to_radians())
        * DMat3::from_rotation_y(f64::from(ry).to_radians())
        * DMat3::from_rotation_x(f64::from(rx).to_radians())
        * DMat3::from_diagonal(DVec3::new(sx.into(), sy.into(), sz.into()));
    Ok(DAffine3::from_mat3_translation(
        matrix,
        meters(id, t.position)?,
    ))
}

fn fraction(i: usize, n: usize) -> f64 {
    i as f64 / n.saturating_sub(1).max(1) as f64
}

fn count(id: Id, n: i64) -> Result<usize> {
    usize::try_from(n)
        .ok()
        .filter(|n| (1..=MAX_COUNT).contains(n))
        .ok_or_else(|| Problem::new(id, "Expected 1 to 1,000,000 pixels"))
}

fn extent(id: Id, x: f32) -> Result<f64> {
    if x.is_finite() && x > 0. {
        Ok(x.into())
    } else {
        Err(Problem::new(id, "Expected a positive finite length"))
    }
}

fn polyline(id: Id, points: &[Point], n: usize) -> Result<Vec<DVec3>> {
    let mut knots = vec![];
    let mut length = 0.;
    let mut previous = None;
    for &point in points {
        let p = meters(id, point)?;
        if let Some(q) = previous {
            if p == q {
                continue;
            }
            length += p.distance(q);
        }
        knots.push((length, p));
        previous = Some(p);
    }
    if knots.len() < 2 {
        return Err(Problem::new(id, "A polyline needs distinct points"));
    }
    let mut end = 1;
    let mut samples = Vec::with_capacity(n);
    for i in 0..n {
        let at = length * fraction(i, n);
        while knots[end].0 < at {
            end += 1
        }
        let (a, p) = knots[end - 1];
        let (b, q) = knots[end];
        samples.push(if at == b {
            q
        } else {
            p.lerp(q, (at - a) / (b - a))
        });
    }
    Ok(samples)
}

// Along a grid, the fast coordinate follows the selected axis. A
// singleton dimension stays on the selected corner's edge.
fn positions(id: Id, g: &ShapeGeometry) -> Result<(Vec<DVec3>, usize)> {
    let line = match *g {
        ShapeGeometry::Pixel => vec![DVec3::ZERO],
        ShapeGeometry::Line { count: n, length } => {
            let n = count(id, n)?;
            let length = extent(id, length)?;
            (0..n)
                .map(|i| DVec3::X * (length * fraction(i, n)))
                .collect()
        }
        ShapeGeometry::Polyline {
            count: n,
            ref points,
        } => polyline(id, points, count(id, n)?)?,
        ShapeGeometry::Arc {
            radius,
            start_degrees,
            sweep_degrees,
            count: n,
            closed,
        } => {
            let r = extent(id, radius)?;
            let n = count(id, n)?;
            if !start_degrees.is_finite()
                || !sweep_degrees.is_finite()
                || sweep_degrees == 0.
                || sweep_degrees.abs() > 360.
            {
                return Err(Problem::new(
                    id,
                    "An arc requires finite angles and a nonzero sweep of at most 360 degrees",
                ));
            }
            (0..n)
                .map(|i| {
                    let share = fraction(i, n + usize::from(closed));
                    let angle = f64::from(start_degrees) + f64::from(sweep_degrees) * share;
                    let (sin, cos) = angle.to_radians().sin_cos();
                    DVec3::new(cos * r, sin * r, 0.)
                })
                .collect()
        }
        ShapeGeometry::Grid {
            columns,
            rows,
            width,
            height,
            ref axis,
            ref corner,
            serpentine,
        } => {
            let w = extent(id, width)?;
            let h = extent(id, height)?;
            let n = count(
                id,
                rows.checked_mul(columns)
                    .ok_or_else(|| Problem::new(id, "Grid dimensions overflow"))?,
            )?;
            let cols = count(id, columns)?;
            let rows = count(id, rows)?;
            let across = matches!(axis, GridAxis::Rows);
            let len = if across { cols } else { rows };
            let right = matches!(corner, GridCorner::BottomRight | GridCorner::TopRight);
            let top = matches!(corner, GridCorner::TopLeft | GridCorner::TopRight);
            let points = (0..n)
                .map(|i| {
                    let (slow, fast) = (i / len, i % len);
                    let fast = if serpentine && slow % 2 != 0 {
                        len - 1 - fast
                    } else {
                        fast
                    };
                    let (x, y) = if across { (fast, slow) } else { (slow, fast) };
                    let (u, v) = (fraction(x, cols), fraction(y, rows));
                    DVec3::new(
                        w * if right { 1. - u } else { u },
                        h * if top { 1. - v } else { v },
                        0.,
                    )
                })
                .collect();
            return Ok((points, len));
        }
    };
    let n = line.len();
    Ok((line, n))
}

struct Local {
    shape: usize,
    point: DVec3,
    diameter: f32,
    strand: u32,
    along: u32,
}

fn expand(id: Id, definition: &FixtureDefinition) -> Result<Vec<Local>> {
    let mut names = BTreeSet::new();
    let mut local = vec![];
    let mut base = 0;
    for (shape_index, shape) in definition.shapes.iter().enumerate() {
        if !names.insert(&shape.name) {
            return Err(Problem::new(
                id,
                format!("Duplicate shape '{}'", shape.name.0),
            ));
        }
        if !(1..=100_000_000).contains(&shape.diameter.0) {
            return Err(Problem::new(
                id,
                "Expected pixel diameter from one micrometer to 100 meters",
            ));
        }
        let matrix = transform(id, &shape.transform)?;
        let (mut coords, len) = positions(id, &shape.geometry)?;
        if coords.len() + local.len() > MAX_COUNT {
            return Err(Problem::new(id, "Fixture exceeds 1,000,000 pixels"));
        }
        if shape.reverse {
            coords.reverse()
        }
        let strands = coords.len() / len;
        for (i, p) in coords.into_iter().enumerate() {
            let point = matrix.transform_point3(p);
            if !point.as_vec3().is_finite() {
                return Err(Problem::new(id, "Shape position is not finite"));
            }
            local.push(Local {
                shape: shape_index,
                point,
                diameter: shape.diameter.0 as f32 / 1_000_000.,
                strand: (base + i / len) as u32,
                along: (i % len) as u32,
            });
        }
        base += strands;
    }
    Ok(local)
}

/// One sample before fixture placement. Shape ordinals refer to the ordered
/// shape list while the returned array itself follows wiring order.
pub struct ShapePixel {
    pub shape: usize,
    pub position: [f64; 3],
    pub diameter: f32,
}
impl Project {
    pub fn fixture_pixels(&self, id: Id) -> Result<Vec<ShapePixel>> {
        let Declaration::FixtureDefinition(definition) = self.get(id)? else {
            return Err(Problem::new(id, "Expected fixture definition"));
        };
        Ok(expand(id, definition)?
            .into_iter()
            .map(|p| ShapePixel {
                shape: p.shape,
                position: p.point.to_array(),
                diameter: p.diameter,
            })
            .collect())
    }
    pub(crate) fn fixture_size(&self, definition: Id) -> Result<usize> {
        let Declaration::FixtureDefinition(d) = self.get(definition)? else {
            return Err(Problem::new(definition, "Expected fixture definition"));
        };
        Ok(expand(definition, d)?.len())
    }
    pub fn geometry(&self) -> Result<Geometry> {
        self.layout_geometry(self.settings()?.layout.id)
    }
    pub fn layout_geometry(&self, id: Id) -> Result<Geometry> {
        let Declaration::Layout(layout) = self.get(id)? else {
            return Err(Problem::new(id, "Expected layout"));
        };
        let mut definitions = BTreeMap::new();
        // Validate unplaced definitions too. Each placed instance uses
        // the same ordered local coordinates regardless of its transform.
        for (&owner, decl) in &self.objects {
            if let Declaration::FixtureDefinition(def) = decl.as_ref() {
                definitions.insert(owner, expand(owner, def)?);
            }
        }
        let mut result = Geometry {
            pixels: vec![],
            diameters: vec![],
            fixtures: vec![],
            targets: BTreeMap::new(),
        };
        let mut all = BTreeSet::new();
        let mut groups = BTreeMap::new();
        for item in &layout.items {
            let name = match item {
                LayoutItem::Group { name, .. } | LayoutItem::Fixture { name, .. } => {
                    name.0.as_str()
                }
            };
            if !all.insert(name) {
                return Err(Problem::new(id, format!("Duplicate layout item '{name}'")));
            }
            match item {
                LayoutItem::Group { members, .. } => {
                    groups.insert(name, members.as_slice());
                }
                LayoutItem::Fixture {
                    definition,
                    transform: t,
                    ..
                } => {
                    let source = definitions.get(&definition.id).ok_or_else(|| {
                        Problem::new(id, format!("Missing definition for fixture '{name}'"))
                    })?;
                    let fixture = u32::try_from(result.fixtures.len())
                        .map_err(|_| Problem::new(id, "Too many fixtures"))?;
                    let matrix = transform(id, t)?;
                    let start = result.pixels.len();
                    for (i, p) in source.iter().enumerate() {
                        let point = matrix.transform_point3(p.point).as_vec3();
                        if !point.is_finite() {
                            return Err(Problem::new(
                                id,
                                format!("Nonfinite position in fixture '{name}'"),
                            ));
                        }
                        result.diameters.push(p.diameter);
                        result.pixels.push(Pixel {
                            fixture,
                            local: i as u32,
                            strand: p.strand,
                            along: p.along,
                            position: point.to_array().map(Number::new),
                        });
                    }
                    result.fixtures.push(name.to_owned());
                    result.targets.insert(
                        name.to_owned(),
                        vec![(start..result.pixels.len()).collect()],
                    );
                }
            }
        }
        let mut listed = BTreeSet::new();
        for name in &layout.root {
            if !all.contains(name.0.as_str()) || !listed.insert(name.0.as_str()) {
                return Err(Problem::new(
                    id,
                    format!("Unknown or repeated root item '{}'", name.0),
                ));
            }
        }
        for (&group, members) in &groups {
            let mut seen = BTreeSet::new();
            for member in *members {
                let (name, range) = match member {
                    Member::Name(name) => (&name.0, None),
                    Member::Slice(s) => (&s.fixture.0, Some((s.start, s.count))),
                };
                if !all.contains(name.as_str()) || !seen.insert((name, range)) {
                    return Err(Problem::new(
                        id,
                        format!("Unknown or repeated member '{name}' in '{group}'"),
                    ));
                }
                listed.insert(name.as_str());
            }
        }
        if let Some(missing) = all.difference(&listed).next() {
            return Err(Problem::new(
                id,
                format!("Layout item '{missing}' has no parent"),
            ));
        }
        // Explicit postorder bounds the call stack even for malformed
        // deep hierarchies. Expand each group once and reuse it at parents.
        let mut active = BTreeSet::new();
        for &group in groups.keys() {
            let mut stack = vec![(group, false)];
            while let Some((name, ready)) = stack.pop() {
                if result.targets.contains_key(name) {
                    continue;
                }
                let children = groups[name];
                if !ready {
                    if !active.insert(name) {
                        return Err(Problem::new(id, format!("Layout cycle through '{name}'")));
                    }
                    stack.push((name, true));
                    for member in children.iter().rev() {
                        if let Member::Name(child) = member {
                            stack.push((&child.0, false))
                        }
                    }
                    continue;
                }
                let mut seen = BTreeSet::new();
                let mut ordered = vec![];
                let mut append = |pixels: &[usize]| {
                    let fresh: Vec<_> =
                        pixels.iter().copied().filter(|p| seen.insert(*p)).collect();
                    if !fresh.is_empty() {
                        ordered.push(fresh)
                    }
                };
                for member in children {
                    match member {
                        Member::Name(child) => {
                            for pixels in &result.targets[&child.0] {
                                append(pixels)
                            }
                        }
                        Member::Slice(s) => {
                            let name = &s.fixture.0;
                            let invalid = || Problem::new(id, format!("Invalid slice of '{name}'"));
                            if groups.contains_key(name.as_str()) || s.count <= 0 {
                                return Err(invalid());
                            }
                            let start = usize::try_from(s.start).map_err(|_| invalid())?;
                            let end =
                                usize::try_from(s.start.checked_add(s.count).ok_or_else(invalid)?)
                                    .map_err(|_| invalid())?;
                            let pixels = &result.targets[name][0];
                            append(pixels.get(start..end).ok_or_else(invalid)?);
                        }
                    }
                }
                result.targets.insert(name.to_owned(), ordered);
                active.remove(name);
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DVec3, Declaration, Distance, FixtureDefinition, GridAxis, GridCorner, Id, LayoutItem,
        Member, Project, ShapeGeometry as G, Transform, positions,
    };
    use crate::data::{self, Layout, Link, Name, Shape, Slice};
    use std::sync::Arc;

    fn origin() -> Transform {
        Transform {
            position: (Distance(0), Distance(0), Distance(0)),
            rotation: (0., 0., 0.),
            scale: (1., 1., 1.),
        }
    }
    fn point(x: i64, y: i64) -> (Distance, Distance, Distance) {
        (
            Distance(x * 1_000_000),
            Distance(y * 1_000_000),
            Distance(0),
        )
    }

    #[test]
    fn polylines_and_arcs_include_only_authored_endpoints() {
        let (samples, _) = positions(
            Id(0),
            &G::Polyline {
                points: vec![point(0, 0), point(1, 0), point(1, 0), point(1, 3)],
                count: 3,
            },
        )
        .unwrap();
        assert_eq!(
            samples,
            [DVec3::ZERO, DVec3::new(1., 1., 0.), DVec3::new(1., 3., 0.)]
        );
        assert!(
            positions(
                Id(0),
                &G::Polyline {
                    points: vec![point(1, 1); 2],
                    count: 1
                }
            )
            .is_err()
        );
        let circle = G::Arc {
            radius: 1.,
            start_degrees: 0.,
            sweep_degrees: 360.,
            count: 4,
            closed: true,
        };
        let (samples, _) = positions(Id(0), &circle).unwrap();
        for (p, q) in samples
            .into_iter()
            .zip([DVec3::X, DVec3::Y, -DVec3::X, -DVec3::Y])
        {
            assert!(p.distance(q) < 1e-14);
        }
        let arc = G::Arc {
            radius: 2.,
            start_degrees: 90.,
            sweep_degrees: -90.,
            count: 3,
            closed: false,
        };
        let (samples, _) = positions(Id(0), &arc).unwrap();
        assert_eq!(samples[2], DVec3::X * 2.);
        assert!(
            positions(
                Id(0),
                &G::Line {
                    length: 1.,
                    count: 1_000_001
                }
            )
            .is_err()
        );
    }

    #[test]
    fn grid_order_reflects_the_selected_edge() {
        let grid = G::Grid {
            columns: 2,
            rows: 3,
            width: 1.,
            height: 2.,
            axis: GridAxis::Columns,
            corner: GridCorner::TopRight,
            serpentine: true,
        };
        let (points, n) = positions(Id(0), &grid).unwrap();
        assert_eq!(n, 3);
        assert_eq!(
            points,
            [(1., 2.), (1., 1.), (1., 0.), (0., 0.), (0., 1.), (0., 2.)]
                .map(|(x, y)| DVec3::new(x, y, 0.))
        );
        let edge = G::Grid {
            columns: 2,
            rows: 1,
            width: 1.,
            height: 2.,
            axis: GridAxis::Rows,
            corner: GridCorner::TopLeft,
            serpentine: false,
        };
        assert_eq!(
            positions(Id(0), &edge).unwrap().0,
            [DVec3::new(0., 2., 0.), DVec3::new(1., 2., 0.)]
        );
    }

    fn name(s: &str) -> Name {
        Name(s.into())
    }
    fn project(members: Vec<Member>) -> Project {
        let mut p = Project::new(Id(0));
        let link = |i| Link {
            id: Id(i),
            member: None,
        };
        let settings = data::Project {
            format: 10,
            description: None,
            layout: link(1),
            routes: vec![],
        };
        let def = FixtureDefinition {
            description: None,
            shapes: vec![Shape {
                name: name("strip"),
                diameter: Distance(10_000),
                reverse: true,
                transform: Transform {
                    position: point(1, 0),
                    scale: (2., 1., 1.),
                    ..origin()
                },
                geometry: G::Line {
                    length: 2.,
                    count: 3,
                },
            }],
        };
        let layout = Layout {
            description: None,
            root: vec![name("all")],
            items: vec![
                LayoutItem::Group {
                    name: name("all"),
                    description: None,
                    members,
                },
                LayoutItem::Fixture {
                    name: name("a"),
                    description: None,
                    definition: link(2),
                    transform: Transform {
                        position: point(3, 0),
                        rotation: (0., 0., 90.),
                        ..origin()
                    },
                },
                LayoutItem::Group {
                    name: name("inner"),
                    description: None,
                    members: vec![Member::Name(name("b")), Member::Name(name("a"))],
                },
                LayoutItem::Fixture {
                    name: name("b"),
                    description: None,
                    definition: link(2),
                    transform: origin(),
                },
            ],
        };
        p.objects
            .insert(Id(0), Arc::new(Declaration::Project(settings)));
        p.objects
            .insert(Id(1), Arc::new(Declaration::Layout(layout)));
        p.objects
            .insert(Id(2), Arc::new(Declaration::FixtureDefinition(def)));
        p
    }
    fn slice(start: i64, count: i64) -> Member {
        Member::Slice(Slice {
            fixture: name("a"),
            start,
            count,
        })
    }
    #[test]
    fn physical_wiring_and_depth_first_first_occurrence() {
        let p = project(vec![slice(1, 1), Member::Name(name("inner"))]);
        let result = p.geometry().unwrap();
        assert_eq!(result.fixtures, ["a", "b"]);
        assert_eq!(
            result.targets["all"],
            vec![vec![1], vec![3, 4, 5], vec![0, 2]]
        );
        for (pos, y) in [5., 3., 1.].into_iter().enumerate() {
            let pixel = &result.pixels[pos];
            assert_eq!(pixel.local, pos as u32);
            assert_eq!(pixel.along, pos as u32);
            assert_eq!(pixel.position.map(|x| x.get().unwrap()), [3., y, 0.]);
        }
    }
    #[test]
    fn reject_duplicates_cycles_unlisted_items_and_invalid_slices() {
        for bad in [
            slice(1, i64::MAX),
            slice(-1, 1),
            slice(2, 2),
            slice(0, 0),
            Member::Name(name("all")),
            Member::Name(name("inner")),
            Member::Name(name("absent")),
        ] {
            assert!(
                project(vec![Member::Name(name("inner")), bad])
                    .geometry()
                    .is_err()
            );
        }
        assert!(project(vec![Member::Name(name("a"))]).geometry().is_err());
    }
}
