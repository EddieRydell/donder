use donder_ir::{Builder, Domain, ExprId, Literal, Op, Pixel, Program, Show};
use donder_values::{Color, Number, Scalar, Tick};
pub(crate) fn constant(n: u32) -> (Program, ExprId) {
    let mut b = Builder::new(
        (0..n)
            .map(|local| Pixel {
                fixture: 0,
                local,
                position: [Number::ZERO; 3],
                strand: 0,
                along: local,
            })
            .collect(),
    )
    .unwrap();
    let color = Color([Number::new(-0.0), Number::MISSING, Number::new(1.5)]);
    let lit = b
        .add(Op::Literal(Literal::Scalar(Scalar::Color(color))), [])
        .unwrap();
    (finish(b, lit), lit)
}
pub(crate) fn finish(mut b: Builder, lit: ExprId) -> Program {
    let d = Domain::signal();
    let i = b.binder(d.index_type()).unwrap();
    let field = b.add(Op::Tabulate(d, i), [lit]).unwrap();
    let show = Show {
        duration: Tick(1000000),
        rate: 100.try_into().unwrap(),
        outputs: vec![],
        routes: vec![],
        always: vec![],
        transitions: vec![],
    };
    let root = b.add(Op::Show(show), [field]).unwrap();
    b.finish(root).unwrap()
}
