//! Nearest-match name suggestions for compiler diagnostics and quick-fixes.
use crate::builtins;

/// Return the unique closest valid candidate to `typed`, or `None` if no
/// candidate is close enough or two distinct candidates tie.
pub(super) fn did_you_mean<'a>(
    typed: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    if typed.is_empty() {
        return None;
    }
    let typed_lower = typed.to_ascii_lowercase();
    let max_distance = match typed.chars().count() {
        0 => return None,
        1..=3 => 1,
        n => (n / 2).min(2),
    };

    let mut best: Option<&'a str> = None;
    let mut best_distance = usize::MAX;
    let mut tied = false;

    for candidate in candidates {
        if candidate.is_empty() || best == Some(candidate) {
            continue;
        }
        let distance = if typed.eq_ignore_ascii_case(candidate) {
            0
        } else {
            let candidate_lower = candidate.to_ascii_lowercase();
            let d = osa_distance(&typed_lower, &candidate_lower);
            if d > max_distance {
                continue;
            }
            d
        };

        if distance < best_distance {
            best = Some(candidate);
            best_distance = distance;
            tied = false;
        } else if distance == best_distance {
            tied = true;
        }
    }

    if tied { None } else { best }
}

/// Map common type names from other languages to Donder's built-in type names.
pub(super) fn type_alias(typed: &str) -> Option<&'static str> {
    match typed.to_ascii_lowercase().as_str() {
        "number" | "f32" | "f64" | "double" | "real" => Some("float"),
        "i32" | "i64" | "u32" | "u64" | "integer" | "uint" => Some("int"),
        "boolean" => Some("bool"),
        "string" | "str" => Some("text"),
        "colour" | "rgb" | "rgba" => Some("color"),
        _ => None,
    }
}

/// If `typed` uniquely matches the field name of one `scope.field` context
/// value (e.g. `x` -> `pixel.x`, `count` -> `target.count`), return the full
/// dotted context name.
pub(super) fn unique_context_field(typed: &str) -> Option<&'static str> {
    let mut matched: Option<&'static str> = None;
    for value in builtins::CONTEXT {
        let Some((_, field)) = value.field() else {
            continue;
        };
        if typed.eq_ignore_ascii_case(field) {
            if matched.is_some() {
                return None;
            }
            matched = Some(value.name);
        }
    }
    matched
}

/// Optimal string alignment (restricted Damerau-Levenshtein) distance.
fn osa_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let m = a.len();
    let n = b.len();
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for (i, row) in dp.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in dp[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=m {
        for j in 1..=n {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut value = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                value = value.min(dp[i - 2][j - 2] + 1);
            }
            dp[i][j] = value;
        }
    }
    dp[m][n]
}
