//! LHS parsing.

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Arg {
    pub name: String,
    /// 1-based start index (0 = absent).
    pub first: i32,
    /// 1-based end index (0 = same as `first`).
    pub last: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Lhs {
    pub object: String,
    pub index: Option<(i32, i32)>,
    pub args: Vec<Arg>,
    pub field: String,
    pub subfield: String,
}

const NAME_MAX: usize = 63;

/// Parses `Name[ a .. b ]` starting at `s`; returns the arg and the remaining text.
/// Object names end at `.`; argument names may contain it (`ASIO128.IN`), as in VB-Audio Matrix.
fn parse_arg(s: &str, stop_at_dot: bool) -> (Arg, &str) {
    let end = s
        .find(|c: char| matches!(c, '[' | ',' | ':' | ')' | '(' | ';') || c <= ' ' || (stop_at_dot && c == '.'))
        .unwrap_or(s.len());
    let mut arg = Arg { name: s[..end].chars().take(NAME_MAX).collect(), ..Default::default() };
    let mut rest = &s[end..];
    if let Some(r) = rest.strip_prefix('[') {
        let close = r.find(']').unwrap_or(r.len());
        let inside = &r[..close];
        let digits = |t: &str| t.chars().filter(|c| c.is_ascii_digit()).fold(0i32, |a, c| a.saturating_mul(10).saturating_add(c as i32 - '0' as i32));
        if let Some((a, b)) = inside.split_once("..") {
            arg.first = digits(a);
            arg.last = digits(b);
        } else {
            arg.first = digits(inside);
        }
        rest = r.get(close + 1..).unwrap_or("");
    }
    (arg, rest)
}

pub fn parse(lhs: &str) -> Option<Lhs> {
    let (head, mut rest) = parse_arg(lhs, true);
    let mut out = Lhs { object: head.name, ..Default::default() };
    if head.first > 0 || lhs[out.object.len()..].starts_with('[') {
        out.index = Some((head.first, head.last));
    }
    if let Some(r) = rest.strip_prefix('(') {
        rest = r;
        loop {
            let (a, r) = parse_arg(rest, false);
            out.args.push(a);
            rest = r;
            match rest.chars().next() {
                Some(',' | ':') => rest = &rest[1..],
                Some(')') => {
                    rest = &rest[1..];
                    break;
                }
                _ => return None,
            }
            if out.args.len() == 4 {
                return None;
            }
        }
    }
    if rest.is_empty() {
        return Some(out);
    }
    let rest = rest.strip_prefix('.')?;
    let (field, sub) = match rest.split_once('.') {
        Some((f, s)) => (f, s),
        None => (rest, ""),
    };
    out.field = field.chars().take(NAME_MAX).collect();
    out.subfield = sub.chars().take(NAME_MAX).collect();
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_with_ranges() {
        let l = parse("Point(ASIO128.IN[1..8],VASIO8.OUT[3]).dBGain").unwrap();
        assert_eq!(l.object, "Point");
        assert_eq!(l.args[0], Arg { name: "ASIO128.IN".into(), first: 1, last: 8 });
        assert_eq!(l.args[1], Arg { name: "VASIO8.OUT".into(), first: 3, last: 0 });
        assert_eq!(l.field, "dBGain");
    }

    #[test]
    fn zone_indexed_object_and_subfield() {
        let z = parse("Zone(A.IN[1],B.OUT[1]:A.IN[4],B.OUT[4]).Mute").unwrap();
        assert_eq!(z.args.len(), 4);
        let p = parse("PresetPatch[12].Recall").unwrap();
        assert_eq!(p.index, Some((12, 0)));
        let s = parse("Slot(ASIO128).Device.ASIO").unwrap();
        assert_eq!((s.field.as_str(), s.subfield.as_str()), ("Device", "ASIO"));
        assert_eq!(parse("Command.Restart").unwrap().field, "Restart");
    }
}
