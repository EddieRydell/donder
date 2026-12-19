/// A reduction over a range of indexes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Reducer {
    Max,
    Min,
    Sum,
    Any,
    All,
    First,
    Last,
    /// An array of the body at each index, computed once per query or
    /// target run.
    Table,
    /// `table sum`: an array one entry longer than the range; entry `k` sums
    /// the body at the first `k` indices.
    RunningSum,
}

impl Reducer {
    /// Whether the reduction makes an array rather than one value.
    pub fn tabulates(self) -> bool {
        matches!(self, Self::Table | Self::RunningSum)
    }
}

impl Reducer {
    /// Every reducer, in reference order.
    pub const ALL: [Self; 9] = [
        Self::Max,
        Self::Min,
        Self::Sum,
        Self::Any,
        Self::All,
        Self::First,
        Self::Last,
        Self::Table,
        Self::RunningSum,
    ];

    /// The words scripts write.
    pub fn name(self) -> &'static str {
        match self {
            Self::Max => "max",
            Self::Min => "min",
            Self::Sum => "sum",
            Self::Any => "any",
            Self::All => "all",
            Self::First => "first",
            Self::Last => "last",
            Self::Table => "table",
            Self::RunningSum => "table sum",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::Max => "The largest value of the body over the range.",
            Self::Min => "The smallest value of the body over the range.",
            Self::Sum => "The sum of the body over the range.",
            Self::Any => "Whether the body holds for some index.",
            Self::All => "Whether the body holds for every index.",
            Self::First => "The body at the first index whose guards pass, or `else`.",
            Self::Last => "The body at the last index whose guards pass, or `else`.",
            Self::Table => {
                "An array of the body at each index of at most 128, computed once per frame from parameters, time and the target; index it with `[k]` from 0."
            }
            Self::RunningSum => {
                "The body's running sums over at most 127 indices: entry `k` sums the first `k` values, so entry 0 is zero and the last is the total."
            }
        }
    }

    /// The reducer a one-word name spells.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|reducer| reducer.name() == name)
    }
}
