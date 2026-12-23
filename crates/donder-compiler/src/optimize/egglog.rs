//! Experimental bridge: serialize real typed scalar subexpressions and
//! conservative facts, not executable code. The external egglog bench runs
//! the rules on each independent lexical scope.
use crate::semantics::Graph;
use donder_language::{ir::{Binary, Node, Op, Ternary, Unary, reachable}, values::{Type, Value}};
use std::{fmt::Write, sync::atomic::{AtomicUsize, Ordering}};

pub(super) fn export(g: &Graph, root: Node) {
    let Some(dir) = std::env::var_os("DONDER_EGGLOG_CORPUS") else { return; };
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    if COUNT.load(Ordering::Relaxed) >= 24 { return; }
    let mut text = String::new();
    let mut samples = Vec::new();
    let name = |n: Node| format!("$n{}", n.index());
    let float = |n| *g.ty(n) == Type::Float;
    for n in reachable(g, root) {
        let term = match *g.op(n) {
            Op::Binary(op, a, b) if float(n) && float(a) && float(b) => {
                let ctor = match op {
                    Binary::Add => Some("Add"),
                    Binary::Subtract => Some("Sub"),
                    Binary::Multiply => Some("Mul"),
                    Binary::Min => Some("Min"),
                    Binary::Max => Some("Max"),
                    Binary::Power => Some("Pow"),
                    _ => None,
                };
                ctor.map(|ctor| format!("({ctor} {} {})", name(a), name(b)))
            }
            Op::Ternary(op, a, b, c) if float(n) && float(a) && float(b) && float(c) => {
                let ctor = match op { Ternary::Clamp => Some("Clamp"), Ternary::Mix => Some("Mix"), _ => None };
                ctor.map(|ctor| format!("({ctor} {} {} {})", name(a), name(b), name(c)))
            }
            Op::Select(p, a, b) if float(n) && float(a) && float(b) =>
                Some(format!("(Choose {} {} {})", name(p), name(a), name(b))),
            Op::Unary(Unary::Exp, a) if float(n) && float(a) =>
                Some(format!("(Exp {})", name(a))),
            _ => None,
        };
        if term.is_some() { samples.push(n); }
        let term = term.unwrap_or_else(|| match g.constant_value(n) {
            Some(Value::Float(v)) if v.is_finite() => format!("(Lit {})", v.to_bits()),
            _ => format!("(Atom {})", n.index()),
        });
        let id = name(n);
        let _ = writeln!(text, "(let {id} {term})");
        if float(n) && g.annotation(n).is_finite() {
            let _ = writeln!(text, "(Finite {id})");
        }
        if g.domain(n).per_pixel() {
            let _ = writeln!(text, "(Pixel {id})");
        } else {
            let _ = writeln!(text, "(Uniform {id})");
        }
        if let Op::Ternary(Ternary::Clamp, _, lo, hi) = *g.op(n)
            && float(lo) && float(hi)
            && g.annotation(lo).is_finite() && g.annotation(hi).is_finite()
            && g.annotation(lo).max <= g.annotation(hi).min {
            let _ = writeln!(text, "(Ordered {} {})", name(lo), name(hi));
        }
    }
    if samples.len() < 4 { return; }
    let index = COUNT.fetch_add(1, Ordering::Relaxed);
    if index >= 24 { return; }
    let _ = writeln!(text, "(run 20)");
    for n in samples.into_iter().rev().take(4) {
        let _ = writeln!(text, "(extract {})", name(n));
    }
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("egglog corpus directory: {e}"));
    std::fs::write(dir.join(format!("scope-{index:02}.egg")), text)
        .unwrap_or_else(|e| panic!("egglog corpus write: {e}"));
}
