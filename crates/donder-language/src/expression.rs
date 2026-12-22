//! Operations common to the checked surface and IR arenas. Handles remain
//! distinct so a node from one arena cannot be used in the other.

// Both arenas build the same scalar terms. Each owns its add method, which
// checks the surface obligations or interns the IR node, respectively.
macro_rules! constructors {
    () => {
        pub fn constant(&mut self, value: Value) -> Node {
            let ty = $crate::scalar::value_type(&value);
            self.typed_constant(value, ty)
        }
        pub fn typed_constant(&mut self, value: Value, ty: Type) -> Node {
            self.add(Op::Constant(Constant {
                value: $crate::scalar::numeric(value),
                ty,
            }))
        }
        pub fn float(&mut self, value: f32) -> Node {
            self.constant(Value::Float(value))
        }
        pub fn int(&mut self, value: i32) -> Node {
            self.constant(Value::Int(value))
        }
        pub fn bool(&mut self, value: bool) -> Node {
            self.constant(Value::Bool(value))
        }
        pub fn color(&mut self, value: Color) -> Node {
            self.constant(Value::Color(value))
        }
        pub fn unary(&mut self, op: Unary, a: Node) -> Node {
            self.add(Op::Unary(op, a))
        }
        pub fn binary(&mut self, op: Binary, a: Node, b: Node) -> Node {
            self.add(Op::Binary(op, a, b))
        }
        pub fn ternary(&mut self, op: Ternary, a: Node, b: Node, c: Node) -> Node {
            self.add(Op::Ternary(op, a, b, c))
        }
        pub fn quaternary(&mut self, op: Quaternary, a: Node, b: Node, c: Node, d: Node) -> Node {
            self.add(Op::Quaternary(op, a, b, c, d))
        }
        pub fn select(&mut self, condition: Node, yes: Node, no: Node) -> Node {
            self.add(Op::Select(condition, yes, no))
        }
        pub fn switch(&mut self, index: Node, arms: Box<[Node]>) -> Node {
            self.add(Op::Switch { index, arms })
        }
        /// Whether the pixel `offset` pixels along the fixture exists.
        pub fn present(&mut self, offset: Node) -> Node {
            let index = self.add(Op::Context(Context::PixelIndex));
            let at = self.binary(Binary::Add, index, offset);
            let zero = self.int(0);
            let count = self.add(Op::Context(Context::TargetCount));
            let low = self.binary(Binary::GreaterEqual, at, zero);
            let high = self.binary(Binary::Less, at, count);
            self.and(low, high)
        }

        /// `a && b`: a choice, so `b` stays lazy where scheduling branches.
        pub fn and(&mut self, a: Node, b: Node) -> Node {
            let no = self.bool(false);
            self.select(a, b, no)
        }
        /// `a || b`.
        pub fn or(&mut self, a: Node, b: Node) -> Node {
            let yes = self.bool(true);
            self.select(a, yes, b)
        }
    };
}
pub(crate) use constructors;

/// Both arenas allocate operands before their users. Visit each live node
/// once in reverse order, then return it in construction order.
pub(crate) fn reachable<N: Copy>(
    nodes: impl DoubleEndedIterator<Item = N> + ExactSizeIterator,
    root: N,
    index: impl Fn(N) -> usize,
    operands: impl Fn(N) -> Vec<N>,
) -> Vec<N> {
    let mut live = vec![false; nodes.len()];
    live[index(root)] = true;
    let mut result = Vec::new();
    for node in nodes.rev() {
        if live[index(node)] {
            result.push(node);
            for arg in operands(node) {
                live[index(arg)] = true;
            }
        }
    }
    result.reverse();
    result
}
