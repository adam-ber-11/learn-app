//! Text normalization shared by graders (FORMAT.md §5).

use crate::model::course::GradingOptions;

/// Apply the configured normalization to `input`:
/// 1. collapse internal whitespace runs to a single space (if `normalize`;
///    a run at the very start/end is then naturally dropped),
/// 2. trim ends (if `trim`),
/// 3. lowercase (unless `case_sensitive`).
pub fn normalize(input: &str, opts: &GradingOptions) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_ws_run = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if opts.normalize {
                // Emit one space per run, but never at the start.
                if !out.is_empty() && !in_ws_run {
                    out.push(' ');
                    in_ws_run = true;
                }
            } else {
                out.push(ch);
            }
        } else {
            in_ws_run = false;
            if opts.case_sensitive {
                out.push(ch);
            } else {
                out.extend(ch.to_lowercase());
            }
        }
    }
    if opts.trim {
        out.trim().to_string()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(normalize: bool, case_sensitive: bool, trim: bool) -> GradingOptions {
        GradingOptions {
            normalize,
            case_sensitive,
            trim,
            regex: true,
        }
    }

    #[test]
    fn default_normalization() {
        let o = opts(true, false, true);
        assert_eq!(normalize("  The   Domain ", &o), "the domain");
    }

    #[test]
    fn case_sensitive_preserves_case() {
        let o = opts(true, true, true);
        assert_eq!(normalize(" The Domain ", &o), "The Domain");
    }

    #[test]
    fn no_trim_keeps_edges() {
        let o = opts(false, false, false);
        assert_eq!(normalize("  a  b  ", &o), "  a  b  ");
    }

    #[test]
    fn no_normalize_keeps_whitespace_runs() {
        let o = opts(false, false, true);
        assert_eq!(normalize("a   b", &o), "a   b");
    }

    #[test]
    fn tabs_and_newlines_collapse() {
        let o = opts(true, false, true);
        assert_eq!(normalize("a\t\n  b", &o), "a b");
    }
}
