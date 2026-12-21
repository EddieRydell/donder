use super::{Arc, Codec, Context, Diagnostic, FieldType, Kind, Value, invalid, model, output};
use model::{Bool, Color, Distance, Duration, Float, Integer, MarkTime, Member, Name, Path, Slice};

macro_rules! simple {
    ($t:ident, $k:ident, $pat:pat => $read:expr, $value:ident => $write:expr) => {
        impl Codec for $t {
            const FIELD: FieldType = FieldType::$k;
            fn read(_: &mut impl Context, value: &Value) -> Result<Self, Diagnostic> {
                match &value.kind {
                    $pat => Ok($read),
                    _ => Err(invalid(value, concat!("Expected ", stringify!($k)))),
                }
            }
            fn write(&self, _: &impl Context) -> Result<Value, String> {
                let $value = self;
                Ok(output($write))
            }
        }
    };
}
simple!(Bool,Bool,Kind::Bool(b)=>*b,b=>Kind::Bool(*b));
simple!(Color,Color,Kind::Color(c)=>*c,c=>Kind::Color(*c));
simple!(String,String,Kind::Text(s)=>s.clone(),s=>Kind::Text(s.clone()));
simple!(Distance,Distance,Kind::Distance(n)=>Self(*n),x=>Kind::Distance(x.0));
simple!(Duration,Duration,Kind::Duration(n)=>Self(*n),x=>Kind::Duration(x.0));

impl Codec for Name {
    const FIELD: FieldType = FieldType::Name;
    fn read(_: &mut impl Context, value: &Value) -> Result<Self, Diagnostic> {
        if let Kind::Ref(names) = &value.kind
            && let [name] = &names[..]
        {
            Ok(Self(name.clone()))
        } else {
            Err(invalid(value, "Expected an unqualified name"))
        }
    }
    fn write(&self, _: &impl Context) -> Result<Value, String> {
        Ok(output(Kind::Ref(vec![self.0.clone()])))
    }
}

impl Codec for Path {
    const FIELD: FieldType = FieldType::Path;
    fn read(cx: &mut impl Context, value: &Value) -> Result<Self, Diagnostic> {
        let Kind::Path(p) = &value.kind else {
            return Err(invalid(value, "Expected an asset path"));
        };
        let path = Self(p.clone());
        cx.asset(&path, value.span);
        Ok(path)
    }
    fn write(&self, _: &impl Context) -> Result<Value, String> {
        Ok(output(Kind::Path(self.0.clone())))
    }
}

pub(super) fn integer(value: &Value) -> Result<Integer, Diagnostic> {
    match value.kind {
        Kind::Integer(i) => Ok(i),
        Kind::Float(f) if f.fract() == 0. && (i64::MIN as f32..-(i64::MIN as f32)).contains(&f) => {
            Ok(f as i64)
        }
        _ => Err(invalid(value, "Expected a whole number")),
    }
}

impl Codec for Integer {
    const FIELD: FieldType = FieldType::Integer;
    fn read(_: &mut impl Context, value: &Value) -> Result<Self, Diagnostic> {
        integer(value)
    }
    fn write(&self, _: &impl Context) -> Result<Value, String> {
        Ok(output(Kind::Integer(*self)))
    }
}
impl Codec for Float {
    const FIELD: FieldType = FieldType::Float;
    fn read(_: &mut impl Context, value: &Value) -> Result<Self, Diagnostic> {
        match value.kind {
            Kind::Integer(i) => Ok(i as f32),
            Kind::Float(f) if f.is_finite() => Ok(f),
            _ => Err(invalid(value, "Expected a finite number")),
        }
    }
    fn write(&self, _: &impl Context) -> Result<Value, String> {
        if !self.is_finite() {
            return Err("Cannot print a non-finite number".into());
        }
        Ok(output(Kind::Float(*self)))
    }
}

impl<T: Codec> Codec for Option<T> {
    const FIELD: FieldType = FieldType::Optional(&T::FIELD);
    fn read(cx: &mut impl Context, value: &Value) -> Result<Self, Diagnostic> {
        if matches!(value.kind, Kind::None) {
            Ok(None)
        } else {
            T::read(cx, value).map(Some)
        }
    }
    fn write(&self, cx: &impl Context) -> Result<Value, String> {
        self.as_ref()
            .map_or_else(|| Ok(output(Kind::None)), |x| x.write(cx))
    }
}
impl<T: Codec> Codec for Vec<T> {
    const FIELD: FieldType = FieldType::List(&T::FIELD);
    fn read(cx: &mut impl Context, value: &Value) -> Result<Self, Diagnostic> {
        let Kind::List(items) = &value.kind else {
            return Err(invalid(value, "Expected a list"));
        };
        items.iter().map(|item| T::read(cx, item)).collect()
    }
    fn write(&self, cx: &impl Context) -> Result<Value, String> {
        Ok(output(Kind::List(
            self.iter()
                .map(|item| item.write(cx))
                .collect::<Result<_, _>>()?,
        )))
    }
}
impl<T: Codec> Codec for Arc<T> {
    const FIELD: FieldType = T::FIELD;
    fn read(cx: &mut impl Context, value: &Value) -> Result<Self, Diagnostic> {
        T::read(cx, value).map(Arc::new)
    }
    fn write(&self, cx: &impl Context) -> Result<Value, String> {
        self.as_ref().write(cx)
    }
}

macro_rules! tuple {
    ($($t:ident:$x:ident),+) => {
        impl<$($t:Codec),+> Codec for ($($t,)+){
            const FIELD:FieldType=FieldType::Tuple(&[$($t::FIELD),+]);
            fn read(cx:&mut impl Context,value:&Value)->Result<Self,Diagnostic>{
                if let Kind::Tuple(values)=&value.kind && let [$($x),+]=&values[..]{
                    Ok(($($t::read(cx,$x)?,)+))
                }else{Err(invalid(value,format!("Expected {}",Self::FIELD)))}
            }
            fn write(&self,cx:&impl Context)->Result<Value,String>{
                let ($($x,)+)=self;
                Ok(output(Kind::Tuple(vec![$($x.write(cx)?),+])))
            }
        }
    };
}
tuple!(A:a,B:b);
tuple!(A:a,B:b,C:c);
tuple!(A:a,B:b,C:c,D:d);

impl Codec for Member {
    const FIELD: FieldType = FieldType::Choice(&[Name::FIELD, Slice::FIELD]);
    fn read(cx: &mut impl Context, value: &Value) -> Result<Self, Diagnostic> {
        match &value.kind {
            Kind::Ref(_) => Name::read(cx, value).map(Self::Name),
            _ => Slice::read(cx, value).map(Self::Slice),
        }
    }
    fn write(&self, cx: &impl Context) -> Result<Value, String> {
        match self {
            Self::Name(x) => x.write(cx),
            Self::Slice(x) => x.write(cx),
        }
    }
}
impl Codec for MarkTime {
    const FIELD: FieldType = FieldType::Choice(&[
        <(Duration, Duration)>::FIELD,
        <(Duration, Duration, String)>::FIELD,
    ]);
    fn read(cx: &mut impl Context, value: &Value) -> Result<Self, Diagnostic> {
        if let Kind::Tuple(items) = &value.kind
            && items.len() == 2
        {
            let (t, d) = Codec::read(cx, value)?;
            Ok(Self(t, d, None))
        } else {
            let (t, d, s) = Codec::read(cx, value)?;
            Ok(Self(t, d, Some(s)))
        }
    }
    fn write(&self, cx: &impl Context) -> Result<Value, String> {
        if let Some(label) = &self.2 {
            (self.0, self.1, label.clone()).write(cx)
        } else {
            (self.0, self.1).write(cx)
        }
    }
}
