//! Inline LaTeX fallback converter for Substack paragraphs (which lack native inline LaTeX
//! and inline images): converts simple symbols, superscripts, and subscripts to Unicode and
//! preserves complex structural expressions as readable inline code.

/// Result of converting an inline `$...$` LaTeX expression for Substack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineMathFallback {
    /// Clean Unicode math rendering (plain text inside the paragraph).
    Unicode(String),
    /// Complex structural expression preserved as readable inline code.
    Code(String),
}

/// Converts an inline LaTeX expression for Substack paragraphs.
#[must_use]
pub fn convert_inline_math_for_substack(tex: &str) -> InlineMathFallback {
    let trimmed = tex.trim();
    if trimmed.is_empty() {
        return InlineMathFallback::Unicode(String::new());
    }
    match try_convert_to_unicode(trimmed) {
        Some(rendered) => InlineMathFallback::Unicode(rendered),
        None => InlineMathFallback::Code(trimmed.to_owned()),
    }
}

fn try_convert_to_unicode(input: &str) -> Option<String> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;

    while i < chars.len() {
        match chars[i] {
            '\\' => {
                let (sym, next) = parse_latex_command(&chars, i)?;
                out.push_str(sym);
                i = next;
            }
            '^' => {
                let (rendered, next) = parse_script(&chars, i + 1, map_superscript)?;
                out.push_str(&rendered);
                i = next;
            }
            '_' => {
                let (rendered, next) = parse_script(&chars, i + 1, map_subscript)?;
                out.push_str(&rendered);
                i = next;
            }
            '{' | '}' => {
                // Standalone grouping braces without structural macros are stripped cleanly.
                i += 1;
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }

    Some(out)
}

fn parse_script(
    chars: &[char],
    start: usize,
    mapper: fn(char) -> Option<char>,
) -> Option<(String, usize)> {
    let first = *chars.get(start)?;
    let (group_start, group_end, next) = if first == '{' {
        let close = find_matching_brace(chars, start)?;
        (start + 1, close, close + 1)
    } else {
        (start, start + 1, start + 1)
    };
    if group_start >= group_end {
        return None;
    }
    let mut out = String::with_capacity(group_end - group_start);
    for &ch in &chars[group_start..group_end] {
        if ch.is_whitespace() {
            continue;
        }
        out.push(mapper(ch)?);
    }
    Some((out, next))
}

fn find_matching_brace(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, &ch) in chars.iter().enumerate().skip(open) {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_latex_command(chars: &[char], backslash_pos: usize) -> Option<(&'static str, usize)> {
    let start = backslash_pos + 1;
    let first = *chars.get(start)?;
    if !first.is_ascii_alphabetic() {
        let sym = match first {
            ',' | ';' | ':' | ' ' => " ",
            '!' => "",
            '{' => "{",
            '}' => "}",
            '%' => "%",
            '|' => "‖",
            _ => return None,
        };
        return Some((sym, start + 1));
    }
    let mut end = start;
    while end < chars.len() && chars[end].is_ascii_alphabetic() {
        end += 1;
    }
    let name: String = chars[start..end].iter().collect();
    let sym = lookup_latex_symbol(&name)?;
    Some((sym, end))
}

fn lookup_latex_symbol(name: &str) -> Option<&'static str> {
    const TABLE: &[(&str, &str)] = &[
        // Lowercase Greek
        ("alpha", "α"),
        ("beta", "β"),
        ("gamma", "γ"),
        ("delta", "δ"),
        ("epsilon", "ε"),
        ("varepsilon", "ε"),
        ("zeta", "ζ"),
        ("eta", "η"),
        ("theta", "θ"),
        ("vartheta", "ϑ"),
        ("iota", "ι"),
        ("kappa", "κ"),
        ("lambda", "λ"),
        ("mu", "μ"),
        ("nu", "ν"),
        ("xi", "ξ"),
        ("pi", "π"),
        ("rho", "ρ"),
        ("sigma", "σ"),
        ("tau", "τ"),
        ("upsilon", "υ"),
        ("phi", "φ"),
        ("varphi", "φ"),
        ("chi", "χ"),
        ("psi", "ψ"),
        ("omega", "ω"),
        // Uppercase Greek
        ("Gamma", "Γ"),
        ("Delta", "Δ"),
        ("Theta", "Θ"),
        ("Lambda", "Λ"),
        ("Xi", "Ξ"),
        ("Pi", "Π"),
        ("Sigma", "Σ"),
        ("Upsilon", "Υ"),
        ("Phi", "Φ"),
        ("Psi", "Ψ"),
        ("Omega", "Ω"),
        // Relations & operators
        ("le", "≤"),
        ("leq", "≤"),
        ("ge", "≥"),
        ("geq", "≥"),
        ("ne", "≠"),
        ("neq", "≠"),
        ("approx", "≈"),
        ("equiv", "≡"),
        ("sim", "∼"),
        ("propto", "∝"),
        ("pm", "±"),
        ("mp", "∓"),
        ("times", "×"),
        ("cdot", "·"),
        ("div", "÷"),
        ("to", "→"),
        ("rightarrow", "→"),
        ("leftarrow", "←"),
        ("leftrightarrow", "↔"),
        ("Rightarrow", "⇒"),
        ("Leftarrow", "⇐"),
        ("Leftrightarrow", "⇔"),
        ("mapsto", "↦"),
        ("infty", "∞"),
        ("partial", "∂"),
        ("nabla", "∇"),
        ("forall", "∀"),
        ("exists", "∃"),
        ("in", "∈"),
        ("notin", "∉"),
        ("subset", "⊂"),
        ("subseteq", "⊆"),
        ("supset", "⊃"),
        ("supseteq", "⊇"),
        ("cup", "∪"),
        ("cap", "∩"),
        ("emptyset", "∅"),
        ("varnothing", "∅"),
        ("neg", "¬"),
        ("land", "∧"),
        ("lor", "∨"),
        ("dots", "…"),
        ("ldots", "…"),
        ("cdots", "⋯"),
        ("deg", "°"),
        ("prime", "′"),
    ];
    TABLE
        .iter()
        .find_map(|&(k, v)| (k == name).then_some(v))
}

const fn map_superscript(ch: char) -> Option<char> {
    match ch {
        '0' => Some('⁰'),
        '1' => Some('¹'),
        '2' => Some('²'),
        '3' => Some('³'),
        '4' => Some('⁴'),
        '5' => Some('⁵'),
        '6' => Some('⁶'),
        '7' => Some('⁷'),
        '8' => Some('⁸'),
        '9' => Some('⁹'),
        '+' => Some('⁺'),
        '-' => Some('⁻'),
        '=' => Some('⁼'),
        '(' => Some('⁽'),
        ')' => Some('⁾'),
        'n' => Some('ⁿ'),
        'i' => Some('ⁱ'),
        _ => None,
    }
}

const fn map_subscript(ch: char) -> Option<char> {
    match ch {
        '0' => Some('₀'),
        '1' => Some('₁'),
        '2' => Some('₂'),
        '3' => Some('₃'),
        '4' => Some('₄'),
        '5' => Some('₅'),
        '6' => Some('₆'),
        '7' => Some('₇'),
        '8' => Some('₈'),
        '9' => Some('₉'),
        '+' => Some('₊'),
        '-' => Some('₋'),
        '=' => Some('₌'),
        '(' => Some('₍'),
        ')' => Some('₎'),
        'a' => Some('ₐ'),
        'e' => Some('ₑ'),
        'i' => Some('ᵢ'),
        'j' => Some('ⱼ'),
        'k' => Some('ₖ'),
        'm' => Some('ₘ'),
        'n' => Some('ₙ'),
        'o' => Some('ₒ'),
        'p' => Some('ₚ'),
        'r' => Some('ᵣ'),
        's' => Some('ₛ'),
        't' => Some('ₜ'),
        'u' => Some('ᵤ'),
        'v' => Some('ᵥ'),
        'x' => Some('ₓ'),
        _ => None,
    }
}
