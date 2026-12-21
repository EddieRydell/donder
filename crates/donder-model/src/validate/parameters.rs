//! The same checks apply at clip and operator sites, including disconnected operators.
use super::*;
use crate::{Domain, Parameter, ResourceKind as R, Type};
use donder_values::{Kind, Scalar};

fn unit(x: f32) -> bool {
    (0.0..=1.0).contains(&x)
}
pub(super) fn window((a, b): (f32, f32)) -> Check {
    require(
        unit(a) && unit(b),
        "Binding window endpoints must be in [0, 1]",
    )
}
pub(super) fn stops<T>(items: &[(f32, T)]) -> Check {
    require(
        !items.is_empty()
            && items.iter().all(|(x, _)| unit(*x))
            && items.windows(2).all(|w| w[0].0 <= w[1].0),
        "Expected ordered positions in [0, 1]",
    )
}
pub(super) fn points(items: &[(f32, f32)]) -> Check {
    stops(items)?;
    require(
        items.iter().all(|(_, y)| unit(*y)),
        "Curve values must be in [0, 1]",
    )
}
impl Show<'_> {
    pub(super) fn curve(&self, curve: &InlineCurve) -> Check {
        match curve {
            InlineCurve::Curve { points: p } => points(p),
            InlineCurve::AudioCurve {
                low,
                high,
                attack,
                release,
                gain,
                floor,
                offset,
                response,
                ..
            } => {
                require(self.audio, "Audio curve requires a sequence recording")?;
                require(
                    *low >= 0. && low < high && *high <= 24000.,
                    "Invalid audio band",
                )?;
                clock(*attack)?;
                clock(*release)?;
                require(
                    gain.is_finite()
                        && *gain >= 0.
                        && (0.0..1.0).contains(floor)
                        && offset.is_finite(),
                    "Invalid audio response settings",
                )?;
                points(&response.points)
            }
        }
    }

    pub(super) fn parameters(
        &self,
        def: &Definition,
        params: &Params,
        requests: &mut Requests,
    ) -> Check {
        let mut overrides = params.iter().peekable();
        for p in &def.parameters {
            let value = overrides
                .next_if(|(n, _)| n == &p.name)
                .map(|(_, v)| v)
                .or(p.default.as_ref())
                .ok_or_else(|| format!("Missing or misplaced parameter '{}'", p.name.0))?;
            self.value(def, p, value, true)
                .map_err(|e| format!("Parameter '{}': {e}", p.name.0))?;
        }
        if let Some((n, _)) = overrides.next() {
            return Err(format!(
                "Unknown, duplicate or misplaced parameter '{}'",
                n.0
            ));
        }
        requests.include(def, params).map_err(String::from)
    }
    fn value(&self, def: &Definition, p: &Parameter, v: &Value, top: bool) -> Check {
        if !p.constraints.is_empty() {
            require(
                !matches!(v, Value::Curve(_) | Value::CurveRef(_)),
                "Expected a fixed audio setting",
            )?;
        }
        if top && p.automatable(def) && matches!(v, Value::Curve(_) | Value::CurveRef(_)) {
            return self.literal(def, &Type::Resource(R::Curve), v, None);
        }
        self.literal(def, &p.ty, v, p.range)
    }
    fn literal(
        &self,
        def: &Definition,
        ty: &Type,
        value: &Value,
        range: Option<(Scalar, Scalar)>,
    ) -> Check {
        match (ty, value) {
            (Type::Enum(_), Value::Option(option, fields)) => {
                let variant = def
                    .variants(ty)
                    .and_then(|cases| cases.iter().find(|case| case.name == *option))
                    .ok_or("Unknown enum option")?;
                require(
                    fields.len() == variant.fields.len(),
                    "Expected all option fields",
                )?;
                for (field, (name, value)) in variant.fields.iter().zip(fields) {
                    require(field.name == *name, "Wrong option field or field order")?;
                    self.value(def, field, value, false)?;
                }
            }

            (Type::Scalar(Kind::Int), Value::Integer(i)) => {
                if let Some((Scalar::Int(lo), Scalar::Int(hi))) = range {
                    require((lo..=hi).contains(i), "Integer outside its declared range")?;
                }
            }
            (Type::Scalar(Kind::Float), Value::Float(x)) => {
                require(x.is_finite(), "Expected a finite float")?;
                if let Some((Scalar::Float(lo), Scalar::Float(hi))) = range {
                    require(
                        (lo.get().ok_or("Invalid minimum")?..=hi.get().ok_or("Invalid maximum")?)
                            .contains(x),
                        "Float outside its declared range",
                    )?
                }
            }
            (Type::Scalar(Kind::Bool), Value::Bool(_))
            | (Type::Scalar(Kind::Color), Value::Color(_)) => {}
            (Type::Text, Value::Text(text)) => require(
                text.chars().count() <= donder_values::TEXT_LIMIT,
                "Text too long",
            )?,
            (Type::Product(parts), Value::Array(items)) => {
                let [Type::Field(Domain::Range, item), Type::Scalar(Kind::Int)] = parts.as_slice()
                else {
                    return Err("Expected an array type".into());
                };
                for v in items {
                    self.literal(def, item, v, range)?;
                }
            }
            (Type::Resource(R::Marks | R::Font | R::Image), Value::None) => {}
            (Type::Resource(R::Marks), Value::Marks(l)) => self.mark(l)?,
            (Type::Resource(R::Image), Value::Image(image)) => require(
                (1..=256).contains(&image.size),
                "Expected image size 1 to 256",
            )?,
            (Type::Resource(R::Font), Value::Font(font)) => require(
                (1..=256).contains(&font.height),
                "Expected font height 1 to 256",
            )?,
            (Type::Resource(R::Gradient), Value::Gradient(g)) => stops(&g.stops)?,
            (Type::Resource(R::Gradient), Value::GradientRef(l)) => {
                let Declaration::Gradient(g) = self.project.get(l.id).map_err(|e| e.message)?
                else {
                    return Err("Expected gradient".into());
                };
                require(l.member.is_none(), "Expected gradient declaration")?;
                stops(&g.stops)?
            }
            (Type::Resource(R::Curve), Value::Curve(c)) => self.curve(c)?,
            (Type::Resource(R::Curve), Value::CurveRef(l)) => {
                let Declaration::Curve(c) = self.project.get(l.id).map_err(|e| e.message)? else {
                    return Err("Expected curve".into());
                };
                require(l.member.is_none(), "Expected curve declaration")?;
                points(&c.points)?
            }
            _ => return Err(format!("Wrong parameter type, expected {ty:?}")),
        }
        Ok(())
    }
}
