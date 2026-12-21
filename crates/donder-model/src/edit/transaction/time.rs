use super::*;

fn crop(curve: &mut InlineCurve, left: f64, right: f64) {
    let InlineCurve::Curve { points } = curve else {
        return;
    };
    if points.is_empty() {
        return;
    }
    let at = |x: f32| {
        let i = points.partition_point(|&(t, _)| t <= x);
        if i == 0 {
            return points[0].1;
        }
        let (a, p) = points[i - 1];
        if i == points.len() {
            return p;
        }
        let (b, q) = points[i];
        p + (q - p) * ((x - a) / (b - a))
    };
    let mut result = vec![(0., at(left as f32))];
    let end = at(right as f32);
    for &(t, value) in points.iter() {
        if t <= left as f32 {
            continue;
        }
        if t >= right as f32 {
            // At a step the incoming segment reaches the first ordinate,
            // while sampling the exact endpoint gives the last ordinate.
            if t == right as f32 && value != end {
                result.push((1., value));
            }
            break;
        }
        result.push((((f64::from(t) - left) / (right - left)) as f32, value));
    }
    result.push((1., end));
    *points = result;
}

pub(super) fn retime(
    s: &Site,
    c: &mut Clip,
    start: Duration,
    duration: Duration,
    stretch: bool,
) -> Result<(), Rejection> {
    let Placement::Timed {
        start: old,
        duration: len,
    } = c.placement
    else {
        return Err(s.reject("Expected timed clip"));
    };
    if duration.0 == 0 || len.0 == 0 {
        return Err(s.reject("Expected positive duration"));
    }
    if duration != len
        && !stretch
        && let ClipContent::Automation { curve, .. } = &mut c.content
    {
        let a = (start.0 as f64 - old.0 as f64) / len.0 as f64;
        crop(curve, a, a + duration.0 as f64 / len.0 as f64);
    }
    c.placement = Placement::Timed { start, duration };
    Ok(())
}

pub(super) fn split(
    tx: &mut Batch<'_>,
    s: &Site,
    at: Duration,
    name: &str,
) -> Result<(), Rejection> {
    let (index, Item::Clip(mut left)) = members::extract(tx.p, s, false)? else {
        return Err(s.reject("Expected clip"));
    };
    let Placement::Timed { start, duration } = left.placement else {
        return Err(s.reject("Expected timed clip"));
    };
    let Some(end) = start.0.checked_add(duration.0) else {
        return Err(s.reject("Invalid clip interval"));
    };
    if !(start < at && at.0 < end) {
        return Err(s.reject("Cut must lie inside the clip"));
    }
    let mut right = left.clone();
    right.name = Name(name.into());
    retime(s, &mut left, start, Duration(at.0 - start.0), false)?;
    retime(s, &mut right, at, Duration(end - at.0), false)?;
    if let (
        ClipContent::Effect {
            effect, params: l, ..
        },
        ClipContent::Effect { params: r, .. },
    ) = (&mut left.content, &mut right.content)
    {
        let def =
            tx.p.definition(effect, false)
                .map_err(|e| s.reject(e.message))?;
        let u = (at.0 - start.0) as f64 / duration.0 as f64;
        for (params, a, b) in [(l, 0., u), (r, u, 1.)] {
            for (key, v) in params {
                if !def.parameter(&key.0).is_some_and(|p| p.follows_curve(v)) {
                    continue;
                }
                if let Value::CurveRef(link) = v
                    && let Ok(Declaration::Curve(curve)) = tx.p.get(link.id)
                {
                    *v = Value::Curve(InlineCurve::Curve {
                        points: curve.points.clone(),
                    });
                }
                if let Value::Curve(c) = v {
                    crop(c, a, b)
                }
            }
        }
        let d = members::object(tx.p, s)?;
        let (Declaration::Sequence(Sequence { clips, .. })
        | Declaration::Console(Console { clips, .. })) = d
        else {
            return Err(s.reject("Expected show"));
        };
        for c in clips {
            let ClipContent::Automation { bindings, .. } = &c.content else {
                continue;
            };
            let mut copies = Vec::new();
            for b in bindings {
                if let Binding::ClipParam { clip, param } = &b.binding
                    && clip.name() == Some(&left.name.0)
                {
                    copies.push(Bound {
                        binding: Binding::ClipParam {
                            clip: Link {
                                id: s.owner,
                                member: Some(MemberRef::Name(name.into())),
                            },
                            param: param.clone(),
                        },
                        window: b.window,
                    });
                }
            }
            if !copies.is_empty()
                && let ClipContent::Automation { bindings, .. } = &mut Arc::make_mut(c).content
            {
                bindings.extend(copies);
            }
        }
    }
    tx.replace(s, Item::Clip(left))?;
    let site = members::insert(tx.p, s.owner, Some(index + 1), Item::Clip(right))?;
    tx.claim(site)
}
