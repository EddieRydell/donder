//! Per-body equality saturation (`donder-esat`), constant data sampling,
//! and whole-show extraction.
pub(crate) mod dag_extract;
pub(crate) mod data;
pub(crate) mod extract;
pub(crate) mod search;

pub(crate) use donder_esat::{Band, Interval, Name};

#[cfg(test)]
mod tests {
    use super::Name;
    use crate::optimize::search::{CompileBodyJob, compile_bodies_to_slots};
    use crate::store::TermStore;
    use donder_language::{
        ir::{Binary, Unary},
        values::Value,
    };

    #[test]
    fn search_selects_multiplication_for_a_square() {
        let mut store = TermStore::new();
        let env = store.intern_env_interface(&[]);
        let x = store.theory.make_context(Name::PixelX);
        let two = store.const_val(Value::Float(2.0));
        let power = store.theory.make_binary(Name::Power, x, two);
        store.canonicalize();
        let root = store.find(power);
        let mut state = None;
        let job = CompileBodyJob {
            root,
            finite_nonneg: false,
            env,
            params: &[],
            inputs: 0,
            keep_all: true,
            bake: &[],
        };
        let slots =
            &compile_bodies_to_slots(&mut store, &mut state, &[job], crate::TargetProfile::CpuVm)
                [0][0]
                .1;
        let g = slots.view();
        let (Binary::Multiply, a, b) = g.binary(slots.root).expect("expected multiplication")
        else {
            panic!("expected Binary::Multiply");
        };
        assert_eq!(a, b);
        assert_eq!(g.form(a), super::Name::Context);
        assert_eq!(g.tag(a), super::Name::PixelX);
    }

    #[test]
    fn an_affine_identity_survives_a_discontinuous_consumer() {
        let mut store = TermStore::new();
        let env = store.intern_env_interface(&[]);
        let idx = store.theory.make_context(Name::PixelIndex);
        let x = store.theory.make_unary(Name::IntToFloat, idx);
        let two = store.const_val(Value::Float(2.0));
        let three = store.const_val(Value::Float(3.0));
        let one = store.theory.global_one();
        let t2 = store.theory.make_binary(Name::Multiply, x, two);
        let t3 = store.theory.make_binary(Name::Multiply, x, three);
        let sum = store.theory.make_binary(Name::Add, t2, t3);
        let ratio = store.theory.make_binary(Name::Divide, one, sum);
        let seeded = store.theory.make_unary(Name::Rand, sum);
        store.canonicalize();
        let ratio = store.find(ratio);
        let seeded = store.find(seeded);

        let mut state = None;
        let jobs = [
            CompileBodyJob {
                root: ratio,
                finite_nonneg: false,
                env,
                params: &[],
                inputs: 0,
                keep_all: true,
                bake: &[],
            },
            CompileBodyJob {
                root: seeded,
                finite_nonneg: false,
                env,
                params: &[],
                inputs: 0,
                keep_all: true,
                bake: &[],
            },
        ];
        let compiled =
            compile_bodies_to_slots(&mut store, &mut state, &jobs, crate::TargetProfile::CpuVm);

        let ratio_slots = &compiled[0][0].1;
        let rg = ratio_slots.view();
        let (Binary::Divide, num, den) = rg.binary(ratio_slots.root).expect("expected divide")
        else {
            panic!("expected divide");
        };
        assert_eq!(rg.constant_value(num), Some(Value::Float(1.0)));
        let (Binary::Multiply, ma, mb) = rg.binary(den).expect("expected x * 5.0") else {
            panic!("expected multiply");
        };
        assert!(
            rg.constant_value(ma) == Some(Value::Float(5.0))
                || rg.constant_value(mb) == Some(Value::Float(5.0))
        );

        let seeded_slots = &compiled[1][0].1;
        let sg = seeded_slots.view();
        let (Unary::Rand, arg) = sg.unary(seeded_slots.root).expect("expected rand") else {
            panic!("expected rand");
        };
        let (Binary::Multiply, sa, sb) = sg.binary(arg).expect("expected x * 5.0") else {
            panic!("expected multiply");
        };
        assert!(
            sg.constant_value(sa) == Some(Value::Float(5.0))
                || sg.constant_value(sb) == Some(Value::Float(5.0))
        );
    }

    #[test]
    fn normalization_interns_both_operand_orders() {
        let mut store = TermStore::new();
        let x = store.theory.make_context(Name::PixelIndex);
        let zero = store.theory.global_iz();
        let left = store.theory.make_binary(Name::Add, zero, x);
        let right = store.theory.make_binary(Name::Add, x, zero);
        assert_ne!(x, left);
        assert_ne!(left, right);
        store.canonicalize();
        let cx = store.find(x);
        assert_eq!([left, right].map(|t| store.find(t)), [cx, cx]);
    }
}
