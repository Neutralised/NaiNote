//! A small offline, plain-text math preview. Unsupported syntax stays verbatim.
//! This never replaces the source in the replica or in the export projection.
pub(super) fn preview(source: &str) -> Option<String> {
    if source.len() > 4096 {
        return None;
    }
    let mut chars = source.chars().peekable();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '^' | '_' => {
                let group = chars.next_if_eq(&'{').is_some();
                let digits = if c == '^' {
                    "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻ⁿ"
                } else {
                    "₀₁₂₃₄₅₆₇₈₉₊₋ₙ"
                };
                loop {
                    let i = "0123456789+-n".find(chars.next()?)?;
                    out.push(digits.chars().nth(i)?);
                    if !group || chars.next_if_eq(&'}').is_some() {
                        break;
                    }
                }
            }
            '\\' => {
                let mut name = String::new();
                while let Some(c) = chars.next_if(char::is_ascii_alphabetic) {
                    name.push(c);
                }
                let mut arg = || -> Option<String> {
                    chars.next_if_eq(&'{')?;
                    let mut s = String::new();
                    for c in chars.by_ref() {
                        match c {
                            '{' => return None,
                            '}' => return (!s.is_empty()).then_some(s),
                            _ => s.push(c),
                        }
                    }
                    None
                };
                match name.as_str() {
                    "frac" => {
                        out.push_str(&format!("({})⁄({})", preview(&arg()?)?, preview(&arg()?)?))
                    }
                    "sqrt" => out.push_str(&format!("√({})", preview(&arg()?)?)),
                    _ => out.push(match name.as_str() {
                        "pi" => 'π',
                        "alpha" => 'α',
                        "beta" => 'β',
                        "gamma" => 'γ',
                        "delta" => 'δ',
                        "theta" => 'θ',
                        "lambda" => 'λ',
                        "sigma" => 'σ',
                        "mu" => 'μ',
                        "omega" => 'ω',
                        "Delta" => 'Δ',
                        "sum" => '∑',
                        "int" => '∫',
                        "times" => '×',
                        "cdot" => '·',
                        "pm" => '±',
                        "le" | "leq" => '≤',
                        "ge" | "geq" => '≥',
                        "neq" => '≠',
                        "infty" => '∞',
                        "approx" => '≈',
                        "to" => '→',
                        _ => return None,
                    }),
                }
            }
            '{' | '}' => return None,
            _ => out.push(c),
        }
    }
    Some(out)
}
