use super::*;
use GuiFixtureShape as S;
use d::{Geometry as G, Shape};
use donder_model::geometry::transform;

fn read(g: &G) -> S {
    match *g {
        G::Pixel => S::Pixel,
        G::Line { length, count } => S::Line {
            length,
            count: count as usize,
        },
        G::Polyline { ref points, count } => S::Polyline {
            points: points
                .iter()
                .copied()
                .map(Point3Meters::from_point)
                .collect(),
            count: count as usize,
        },
        G::Arc {
            radius,
            start_degrees,
            sweep_degrees,
            count,
            closed,
        } => S::Arc {
            radius,
            start_degrees,
            sweep_degrees,
            count: count as usize,
            closed,
        },
        G::Grid {
            columns,
            rows,
            width,
            height,
            ref axis,
            ref corner,
            serpentine,
        } => S::Grid {
            columns: columns as usize,
            rows: rows as usize,
            width,
            height,
            serpentine,
            axis: match axis {
                d::GridAxis::Rows => GuiGridAxis::Rows,
                d::GridAxis::Columns => GuiGridAxis::Columns,
            },
            corner: match corner {
                d::GridCorner::TopLeft => GuiGridCorner::TopLeft,
                d::GridCorner::TopRight => GuiGridCorner::TopRight,
                d::GridCorner::BottomLeft => GuiGridCorner::BottomLeft,
                d::GridCorner::BottomRight => GuiGridCorner::BottomRight,
            },
        },
    }
}
fn typed(shape: S) -> Result<G> {
    Ok(match shape {
        S::Pixel => G::Pixel,
        S::Line { length, count } => G::Line {
            length,
            count: count as i64,
        },
        S::Polyline { points, count } => G::Polyline {
            points: points
                .iter()
                .map(Point3Meters::point)
                .collect::<Result<_>>()?,
            count: count as i64,
        },
        S::Arc {
            radius,
            start_degrees,
            sweep_degrees,
            count,
            closed,
        } => G::Arc {
            radius,
            start_degrees,
            sweep_degrees,
            count: count as i64,
            closed,
        },
        S::Grid {
            columns,
            rows,
            width,
            height,
            axis,
            corner,
            serpentine,
        } => G::Grid {
            columns: columns as i64,
            rows: rows as i64,
            width,
            height,
            serpentine,
            axis: match axis {
                GuiGridAxis::Rows => d::GridAxis::Rows,
                GuiGridAxis::Columns => d::GridAxis::Columns,
            },
            corner: match corner {
                GuiGridCorner::TopLeft => d::GridCorner::TopLeft,
                GuiGridCorner::TopRight => d::GridCorner::TopRight,
                GuiGridCorner::BottomLeft => d::GridCorner::BottomLeft,
                GuiGridCorner::BottomRight => d::GridCorner::BottomRight,
            },
        },
    })
}

fn handles(shape: &Shape) -> Vec<DVec3> {
    match shape.geometry {
        G::Pixel => vec![],
        G::Line { length, .. } => vec![DVec3::ZERO, DVec3::X * f64::from(length)],
        G::Grid { width, height, .. } => {
            vec![DVec3::ZERO, DVec3::new(width.into(), height.into(), 0.)]
        }
        G::Polyline { ref points, .. } => points
            .iter()
            .map(|&p| Point3Meters::from_point(p).vec())
            .collect(),
        G::Arc {
            radius,
            start_degrees,
            sweep_degrees,
            closed,
            ..
        } => {
            let at = |angle: f64| {
                let (sin, cos) = angle.to_radians().sin_cos();
                DVec3::new(cos, sin, 0.) * f64::from(radius)
            };
            let mut points = vec![DVec3::ZERO, at(start_degrees.into())];
            if !closed {
                points.push(at(f64::from(start_degrees) + f64::from(sweep_degrees)))
            }
            points
        }
    }
}

pub(super) fn view(session: &ProjectSession, id: Id) -> Result<FixtureGuiDocument> {
    let Declaration::FixtureDefinition(def) = object(session, id)? else {
        return Err(invalid("Expected fixture definition"));
    };
    let source_ref = reference(session, id)?;
    let mut edit_handles = vec![];
    let mut elements = vec![];
    for (i, shape) in def.shapes.iter().enumerate() {
        let element = i + 1;
        let world = transform(id, &shape.transform).map_err(problem)?;
        edit_handles.extend(
            handles(shape)
                .into_iter()
                .enumerate()
                .map(|(index, point)| GuiFixtureHandle {
                    element,
                    index,
                    position: Point3Meters::read(world.transform_point3(point)),
                }),
        );
        elements.push(GuiFixtureElement {
            id: element,
            name: shape.name.0.clone(),
            shape: read(&shape.geometry),
            diameter_meters: meters(shape.diameter),
            reverse: shape.reverse,
            transform: Transform::read(&shape.transform),
        });
    }
    let pixels = session
        .project
        .fixture_pixels(id)
        .map_err(problem)?
        .into_iter()
        .enumerate()
        .map(|(index, p)| SpatialRenderPixel {
            index,
            owner: p.shape + 1,
            position: Point3Meters::read(p.position.into()),
            diameter_meters: meters(def.shapes[p.shape].diameter),
        })
        .collect();
    Ok(FixtureGuiDocument {
        name: source_ref.object_key.clone(),
        source_ref,
        description: def.description.clone(),
        elements,
        handles: edit_handles,
        render_plan: SpatialRenderPlan::new(pixels),
    })
}

fn drag(id: Id, shape: &mut Shape, index: usize, at: Point3Meters) -> Result<()> {
    let world = transform(id, &shape.transform).map_err(problem)?;
    let points = handles(shape);
    if index >= points.len() {
        return Err(invalid("Unknown fixture handle"));
    }
    let t = &mut shape.transform;
    if let G::Line { length, .. } = &mut shape.geometry {
        let other = world.transform_point3(points[1 - index]);
        let (start, end) = if index == 0 {
            (at.vec(), other)
        } else {
            (other, at.vec())
        };
        if t.scale.0 == 0. || start == end {
            return Err(invalid(
                "A line needs two distinct endpoints and nonzero X scale",
            ));
        }
        let direction = (end - start) / f64::from(t.scale.0);
        t.position = Point3Meters::read(start).point()?;
        t.rotation.1 = (-direction.z)
            .atan2(direction.x.hypot(direction.y))
            .to_degrees() as f32;
        t.rotation.2 = direction.y.atan2(direction.x).to_degrees() as f32;
        *length = direction.length() as f32;
        return Ok(());
    }
    if index == 0 && !matches!(shape.geometry, G::Polyline { .. }) {
        t.position = at.point()?;
        return Ok(());
    }
    if world.matrix3.determinant() == 0. {
        return Err(invalid("Cannot move a handle through a singular transform"));
    }
    let local = world.inverse().transform_point3(at.vec());
    match &mut shape.geometry {
        G::Polyline { points, .. } => points[index] = Point3Meters::read(local).point()?,
        G::Grid { width, height, .. } => {
            *width = local.x as f32;
            *height = local.y as f32;
        }
        G::Arc {
            radius,
            start_degrees,
            sweep_degrees,
            ..
        } => {
            let angle = local.y.atan2(local.x).to_degrees() as f32;
            if index == 1 {
                *radius = local.x.hypot(local.y) as f32;
                *start_degrees = angle;
            } else {
                let sign = sweep_degrees.signum();
                let sweep = ((angle - *start_degrees) * sign).rem_euclid(360.);
                *sweep_degrees = sign * if sweep == 0. { 360. } else { sweep };
            }
        }
        G::Pixel | G::Line { .. } => return Err(invalid("Expected an editable handle")),
    }
    Ok(())
}

pub(super) fn apply(session: &mut ProjectSession, id: Id, edit: FixtureGuiEdit) -> Result<Changes> {
    let Declaration::FixtureDefinition(def) = object(session, id)? else {
        return Err(invalid("Expected fixture definition"));
    };
    let mut next = def.clone();
    match edit {
        FixtureGuiEdit::SetElements { elements } => {
            let mut seen = BTreeSet::new();
            let mut used = BTreeSet::new();
            next.shapes = elements
                .into_iter()
                .map(|item| {
                    if item.id == 0 || !seen.insert(item.id) {
                        return Err(invalid("Duplicate or invalid shape ID"));
                    }
                    Ok(Shape {
                        name: name(&item.name, &mut used)?,
                        diameter: distance(item.diameter_meters)?,
                        reverse: item.reverse,
                        transform: item.transform.typed()?,
                        geometry: typed(item.shape)?,
                    })
                })
                .collect::<Result<_>>()?;
        }
        FixtureGuiEdit::MoveHandle {
            id: element,
            index,
            position,
        } => {
            let s = next
                .shapes
                .get_mut(element.wrapping_sub(1))
                .ok_or_else(|| invalid("Unknown fixture element"))?;
            drag(id, s, index, position)?;
        }
        FixtureGuiEdit::ConvertToPixels { id: element } => {
            let i = element.wrapping_sub(1);
            let shape = def
                .shapes
                .get(i)
                .ok_or_else(|| invalid("Unknown fixture element"))?;
            let mut used = def.shapes.iter().map(|s| s.name.0.clone()).collect();
            let mut points = vec![];
            for p in session
                .project
                .fixture_pixels(id)
                .map_err(problem)?
                .into_iter()
                .filter(|p| p.shape == i)
            {
                let name = name(&format!("{}_{}", shape.name.0, points.len() + 1), &mut used)?;
                points.push(Shape {
                    name,
                    diameter: shape.diameter,
                    reverse: false,
                    geometry: G::Pixel,
                    transform: d::Transform {
                        position: Point3Meters::read(p.position.into()).point()?,
                        rotation: (0., 0., 0.),
                        scale: (1., 1., 1.),
                    },
                });
            }
            next.shapes.splice(i..=i, points);
        }
    }
    session.apply(&[Edit::Put(
        Site::object(id),
        Item::Object(Declaration::FixtureDefinition(next)),
    )])
}
