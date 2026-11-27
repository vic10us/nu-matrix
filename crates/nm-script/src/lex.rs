//! Statement splitting.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Set,
    Add,
    Sub,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    /// Left-hand side, verbatim (never contains whitespace).
    pub lhs: String,
    /// `None` for action statements without `=`.
    pub value: Option<String>,
    pub op: Op,
}

impl Statement {
    pub fn is_query(&self) -> bool {
        self.value.as_deref() == Some("?")
    }
}

const MAX_LEN: usize = 0x1fe;

/// Splits a script into statements the way VB-Audio Matrix's tokenizer does.
pub fn split(script: &str) -> Vec<Statement> {
    let chars: Vec<char> = script.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while i < chars.len() && (chars[i] <= ' ' || chars[i] == ',' || chars[i] == ';') {
            i += 1;
        }
        if i >= chars.len() {
            return out;
        }
        let mut lhs = String::new();
        while i < chars.len() && chars[i] > ' ' && chars[i] != ';' && chars[i] != '=' {
            if lhs.len() < MAX_LEN {
                lhs.push(chars[i]);
            }
            i += 1;
        }
        // Scan forward to '=' or the end of the statement.
        let mut prev = lhs.chars().last().unwrap_or(' ');
        while i < chars.len() && chars[i] != '=' && chars[i] != ';' {
            prev = chars[i];
            i += 1;
        }
        if i >= chars.len() || chars[i] == ';' {
            out.push(Statement { lhs, value: None, op: Op::Set });
            continue;
        }
        let op = match prev {
            '+' => Op::Add,
            '-' => Op::Sub,
            _ => Op::Set,
        };
        // An operator glued to the LHS ("dBGain+=3") stays part of the LHS, as in VB-Audio Matrix.
        i += 1; // past '='
        while i < chars.len() && chars[i] != '\0' && chars[i] <= ' ' {
            i += 1;
        }
        let mut value = String::new();
        let close = match chars.get(i) {
            Some('"') => Some('"'),
            Some('(') => Some(')'),
            _ => None,
        };
        if close.is_some() {
            i += 1;
        }
        while i < chars.len() && chars[i] >= ' ' {
            let c = chars[i];
            match close {
                None if c == ' ' || c == ',' || c == ';' => break,
                Some(q) if c == q => {
                    i += 1;
                    break;
                }
                _ => {}
            }
            if value.chars().count() < MAX_LEN {
                value.push(c);
            }
            i += 1;
        }
        while i < chars.len() && chars[i] >= ' ' && chars[i] != ';' {
            i += 1;
        }
        out.push(Statement { lhs, value: Some(value), op });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_actions_values_and_ops() {
        let s = split("PresetPatch[2].Recall; Point(A.IN[1],B.OUT[2]).dBGain = -6.5;\nZone(a,b:c,d).dBGain += 3 ,x.Name = \"Hello World\"; y = (1, 2); q = ?;");
        assert_eq!(s[0], Statement { lhs: "PresetPatch[2].Recall".into(), value: None, op: Op::Set });
        assert_eq!(s[1].value.as_deref(), Some("-6.5"));
        assert_eq!(s[2].op, Op::Add);
        assert_eq!(s[2].lhs, "Zone(a,b:c,d).dBGain");
        // After a value VB-Audio Matrix skips to the next ';': ` ,x.Name = "…"` is swallowed.
        assert_eq!(s.len(), 5);
        assert_eq!(s[3].value.as_deref(), Some("1, 2"));
        assert!(s[4].is_query());
        let q = split("a.Name = \"Hello World\";");
        assert_eq!(q[0].value.as_deref(), Some("Hello World"));
    }
}
