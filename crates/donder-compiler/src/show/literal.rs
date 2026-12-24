use donder_language::values::Value;
/// Exact identity for literals, including missing values and signed zero.
#[derive(Clone)]
pub(crate) struct Literal(pub(crate) Value);
impl PartialEq for Literal {
    fn eq(&self, other: &Self) -> bool {
        self.0.same(&other.0)
    }
}
impl Eq for Literal {}
impl std::hash::Hash for Literal {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.0.hash_same(h);
    }
}
