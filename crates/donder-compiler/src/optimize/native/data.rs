//! Image and font sampling helpers for constant evaluation.
use donder_language::{ir::Constant, scalar, values::Value as Lit};

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Datum(pub Constant);

impl Datum {
    pub(crate) fn new(value: Lit) -> Self {
        Self(Constant {
            ty: scalar::value_type(&value),
            value,
        })
    }
}

pub(crate) fn sample(a: &Lit, b: &Lit, c: &Lit, d: &Lit) -> Option<Datum> {
    use donder_language::sampling;
    let (i, x, y) = (
        scalar::as_int(b)?,
        scalar::as_float(c)?,
        scalar::as_float(d)?,
    );
    Some(Datum::new(scalar::numeric(match a {
        Lit::Image(p) => Lit::Color(sampling::image_color(&p.view(), i, x, y)),
        Lit::Font(p) => Lit::Float(sampling::glyph_coverage(&p.view(), i, x, y)),
        _ => return None,
    })))
}
