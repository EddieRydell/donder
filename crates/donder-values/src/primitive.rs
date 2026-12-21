use crate::{Color, Number};
use micromath::F32Ext;

// Keep the recorded operation order for ordinary angles. Once a turn
// occupies fewer than 1024 binary32 steps, reduce before the approximation
// to keep its integer quadrant calculation in range for every finite input.
fn angle(x: f32) -> f32 {
    if x.abs() >= 65536.0 {
        x % core::f32::consts::TAU
    } else {
        x
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Kind {
    Bool,
    Int,
    Float,
    Color,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Scalar {
    Bool(bool),
    Int(i32),
    Float(Number),
    Color(Color),
}

impl Scalar {
    pub const fn kind(self) -> Kind {
        match self {
            Self::Int(_) => Kind::Int,
            Self::Float(_) => Kind::Float,
            Self::Bool(_) => Kind::Bool,
            Self::Color(_) => Kind::Color,
        }
    }
}

fn div_rem(a: i32, b: i32) -> (i32, i32) {
    if b == 0 {
        return (0, 0);
    }
    let q = a.wrapping_div(b);
    let r = a.wrapping_rem(b);
    if r != 0 && (r ^ b) < 0 {
        (q - 1, r + b)
    } else {
        (q, r)
    }
}

fn mix(a: Number, b: Number, t: Number) -> Number {
    a.zip(b, |x, y| x + (y - x) * t.raw())
}

fn replace(x: Number, y: Number) -> Number {
    if x.get().is_some() { x } else { y }
}

// One declaration gives both the checked overload and allocation-free kernel.
// Scalar arguments are already widened and variadic operations folded by the caller.
macro_rules! primitives {
    ($($op:ident { $(( $($arg:ident : $kind:ident),+ ) -> $out:ident => $body:expr;)+ })+) => {
        #[derive(Clone,Copy,Debug,Eq,Hash,Ord,PartialEq,PartialOrd)]
        pub enum Primitive { $($op),+ }

        impl Primitive {
            pub const SIGNATURES: &'static [(Self, &'static [Kind])] = &[ $($( (Self::$op, &[$(Kind::$kind),+]), )+)+ ];
            pub fn result(self, args: &[Kind]) -> Option<Kind> {
                match self {
                    $(Self::$op => match args {
                        $([$(Kind::$kind),+] => Some(Kind::$out),)+
                        _=>None,
                    }),+
                }
            }

            pub fn apply(self, args:&[Scalar]) -> Option<Scalar> {
                match self {
                    $(Self::$op => match args {
                        $([$(Scalar::$kind($arg)),+] => {
                            $(let $arg = *$arg;)+
                            Some(Scalar::$out($body))
                        },)+
                        _=>None,
                    }),+
                }
            }
        }
    };
}

primitives! {
    Add {
        (a:Int,b:Int)->Int=>a.wrapping_add(b);
        (a:Float,b:Float)->Float=>a.zip(b,|x,y|x+y);
        (a:Color,b:Color)->Color=>a.zip(b,|x,y|x.zip(y,|v,w|v+w));
    }
    Sub {
        (a:Int,b:Int)->Int=>a.wrapping_sub(b);
        (a:Float,b:Float)->Float=>a.zip(b,|x,y|x-y);
        (a:Color,b:Color)->Color=>a.zip(b,|x,y|x.zip(y,|v,w|v-w));
    }
    Mul {
        (a:Int,b:Int)->Int=>a.wrapping_mul(b);
        (a:Float,b:Float)->Float=>a.zip(b,|x,y|x*y);
        (a:Color,b:Float)->Color=>Color(a.0.map(|x|x.zip(b,|v,w|v*w)));
        (a:Color,b:Color)->Color=>a.zip(b,|x,y|x.zip(y,|v,w|v*w));
    }
    Div {
        (a:Float,b:Float)->Float=>a.zip(b,|x,y|x/y);
        (a:Color,b:Float)->Color=>Color(a.0.map(|x|x.zip(b,|v,w|v/w)));
    }
    FloorDiv {
        (a:Int,b:Int)->Int=>div_rem(a,b).0;
        (a:Float,b:Float)->Float=>a.zip(b,|x,y|libm::floorf(x/y));
    }
    Rem {
        (a:Int,b:Int)->Int=>div_rem(a,b).1;
        (a:Float,b:Float)->Float=>a.zip(b,|x,y|{
            let rem=x%y;
            if rem!=0.0 && rem.is_sign_negative()!=y.is_sign_negative() {rem+y} else {rem}
        });
    }
    Neg {
        (a:Int)->Int=>a.wrapping_neg();
        (a:Float)->Float=>a.map(|x|-x);
    }
    Not { (a:Bool)->Bool=>!a; }
    Equal {
        (a:Int,b:Int)->Bool=>a==b;
        (a:Bool,b:Bool)->Bool=>a==b;
        (a:Float,b:Float)->Bool=>a.raw()==b.raw();
        (a:Color,b:Color)->Bool=>a.0.map(Number::raw)==b.0.map(Number::raw);
    }
    Less {
        (a:Int,b:Int)->Bool=>a<b;
        (a:Float,b:Float)->Bool=>a.raw()<b.raw();
    }
    LessEqual {
        (a:Int,b:Int)->Bool=>a<=b;
        (a:Float,b:Float)->Bool=>a.raw()<=b.raw();
    }
    Abs {
        (a:Int)->Int=>a.wrapping_abs();
        (a:Float)->Float=>a.map(f32::abs);
    }
    Sign {
        (a:Int)->Int=>a.signum();
        (a:Float)->Float=>a.map(|x| if x==0.0 {x} else {x.signum()});
    }
    Min {
        (a:Int,b:Int)->Int=>a.min(b);
        (a:Float,b:Float)->Float=>a.zip(b,f32::min);
        (a:Color,b:Color)->Color=>a.zip(b,|x,y|x.zip(y,f32::min));
    }
    Max {
        (a:Int,b:Int)->Int=>a.max(b);
        (a:Float,b:Float)->Float=>a.zip(b,f32::max);
        (a:Color,b:Color)->Color=>a.maximum(b);
    }
    Lighten { (a:Color,b:Color)->Color=>a.lighten(b); }
    Clamp {
        (x:Int,a:Int,b:Int)->Int=>x.max(a).min(b);
        (x:Float,a:Float,b:Float)->Float=>x.zip(a,f32::max).zip(b,f32::min);
    }
    Mix {
        (a:Float,b:Float,t:Float)->Float=>mix(a,b,t);
        (a:Color,b:Color,t:Float)->Color=>a.zip(b,|x,y|mix(x,y,t));
    }
    Step { (a:Float,b:Float)->Float=>if a.get().is_none() || b.get().is_none() {Number::MISSING} else if b.raw()<a.raw() {Number::ZERO} else {Number::new(1.0)}; }
    Smoothstep { (a:Float,b:Float,t:Float)->Float=>a.zip(b,|x,y|{
        if x==y {return f32::NAN}
        let u=((t.raw()-x)/(y-x)).clamp(0.0,1.0);
        u*u*(3.0-2.0*u)
    }); }
    Sin { (x:Float)->Float=>x.map(|v|F32Ext::sin(angle(v))); }
    Cos { (x:Float)->Float=>x.map(|v|F32Ext::cos(angle(v))); }
    Tan { (x:Float)->Float=>x.map(|v|F32Ext::tan(angle(v))); }
    Atan2 { (y:Float,x:Float)->Float=>y.zip(x,libm::atan2f); }
    Radians { (x:Float)->Float=>x.map(f32::to_radians); }
    Degrees { (x:Float)->Float=>x.map(f32::to_degrees); }
    Sqrt { (x:Float)->Float=>x.map(libm::sqrtf); }
    Exp { (x:Float)->Float=>x.map(libm::expf); }
    Log { (x:Float)->Float=>x.map(libm::logf); }
    Pow { (x:Float,y:Float)->Float=>x.zip(y,libm::powf); }
    Floor { (x:Float)->Float=>x.map(libm::floorf); }
    Ceil { (x:Float)->Float=>x.map(libm::ceilf); }
    Round { (x:Float)->Float=>x.map(libm::roundf); }
    Fract { (x:Float)->Float=>x.map(|v|v-libm::floorf(v)); }
    Int { (x:Float)->Int=>x.raw() as i32; }
    Float {
        (x:Int)->Float=>Number::new(x as f32);
        (x:Bool)->Float=>Number::new(u8::from(x) as f32);
    }
    Present { (x:Float)->Bool=>x.get().is_some(); }
    ValueOr {
        (x:Float,y:Float)->Float=>replace(x,y);
        (x:Color,y:Color)->Color=>x.zip(y,replace);
    }
    Rgb { (r:Float,g:Float,b:Float)->Color=>Color([r,g,b]); }
    Hsv { (h:Float,s:Float,v:Float)->Color=>Color::hsv(h,s,v); }
    Hue { (c:Color)->Float=>c.components()[0]; }
    Saturation { (c:Color)->Float=>c.components()[1]; }
    Intensity { (c:Color)->Float=>c.components()[2]; }
    Red { (c:Color)->Float=>c.0[0]; }
    Green { (c:Color)->Float=>c.0[1]; }
    Blue { (c:Color)->Float=>c.0[2]; }
    Invert { (c:Color)->Color=>Color(c.0.map(|x|x.map(|v|1.0-v))); }
    Rand {
        (seed:Float)->Float=>seed.random();
        (seed:Float,key:Float)->Float=>seed.random().zip(key,|x,y|x*1024.0+y).random();
    }
}
