//! Walk *already parsed* JSON once while numeric spellings and repeated
//! object members still exist. Serde remains responsible for syntax, types,
//! depth limits and escape decoding. The scan shares the tag check and
//! never constructs a second copy of the input tree.
use super::tagged::{Field, Issue, Node};
use super::{AppDocument, RuntimeError};
use std::{borrow::Cow, collections::HashSet};

pub(super) fn check(input: &str, document: Option<&AppDocument>) -> Result<(), RuntimeError> {
    scan(input, document.map_or(Node::Ignore, Node::Document), false)
}

pub(super) fn check_value(input: &str) -> Result<(), RuntimeError> {
    scan(input, Node::Ignore, true)
}

fn scan(input: &str, root: Node<'_>, exact_integers: bool) -> Result<(), RuntimeError> {
    let mut cursor = Cursor {
        input,
        pos: 0,
        keys: Vec::new(),
        exact_integers,
        version: match root {
            Node::Document(d) => d.schema_version,
            _ => 0,
        },
    };
    cursor.space();
    cursor.value(root).map_err(Issue::into_runtime)
}

struct Cursor<'a> {
    input: &'a str,
    pos: usize,
    // All small objects share a stack. Normal field names borrow the file.
    keys: Vec<Cow<'a, str>>,
    exact_integers: bool,
    version: u32,
}

impl<'a> Cursor<'a> {
    fn byte(&self) -> u8 {
        self.input
            .as_bytes()
            .get(self.pos)
            .copied()
            .unwrap_or_default()
    }

    fn space(&mut self) {
        let bytes = self.input.as_bytes();
        while matches!(bytes.get(self.pos), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn value(&mut self, node: Node<'_>) -> Result<(), Issue> {
        // Internally tagged enums also deserialize from positional sequences.
        // Select the same key projection for both representations.
        let saved = node.selected()?;
        let node = saved.as_ref().map(Node::Fields).unwrap_or(node);
        match self.byte() {
            b'{' => self.object(node)?,
            b'[' => {
                self.pos += 1;
                self.space();
                let mut i = 0;
                while self.byte() != b']' {
                    let child = node.child(Field::Index(i), self.byte() == b'n', self.version)?;
                    self.value(child).map_err(|err| err.at(i))?;
                    i += 1;
                    self.separator();
                }
                self.pos += 1;
            }
            b'"' => {
                self.string()?;
            }
            b't' | b'n' => self.pos += 4,
            b'f' => self.pos += 5,
            b'-' | b'0'..=b'9' => self.number()?,
            _ => return Err(self.invalid()),
        }
        Ok(())
    }

    fn invalid(&self) -> Issue {
        Issue::Invalid(format!("工程文件第 {} 字节处的 JSON 无效", self.pos + 1))
    }

    fn separator(&mut self) {
        self.space();
        if self.byte() == b',' {
            self.pos += 1;
            self.space();
        }
    }

    fn object(&mut self, node: Node<'_>) -> Result<(), Issue> {
        self.pos += 1;
        self.space();
        let start = self.keys.len();
        let mut large = None;
        while self.byte() != b'}' {
            let pos = self.pos;
            let key = if self.string()? {
                let decoded = serde_json::from_str::<String>(&self.input[pos..self.pos])
                    .map_err(|e| Issue::Invalid(e.to_string()))?;
                Cow::Owned(decoded)
            } else {
                Cow::Borrowed(&self.input[pos + 1..self.pos - 1])
            };
            // Object fields usually number 2–6. Switch to hashing for maps
            // such as per-reactor settings, avoiding a quadratic scan.
            if self.keys.len() - start == 16 {
                large = Some(self.keys.drain(start..).collect::<HashSet<_>>());
            }
            let seen = match &large {
                Some(keys) => keys.contains(&key),
                None => self.keys[start..].contains(&key),
            };
            if seen {
                return Err(Issue::Invalid(format!(
                    "工程文件第 {} 字节处的键 {key:?} 重复，无法确定应使用哪个值",
                    pos + 1
                )));
            }

            self.space();
            self.pos += 1; // colon
            self.space();
            let child = node.child(Field::Name(&key), self.byte() == b'n', self.version)?;
            self.value(child).map_err(|err| err.at(&key))?;
            if let Some(keys) = &mut large {
                keys.insert(key);
            } else {
                self.keys.push(key);
            }
            self.separator();
        }
        self.keys.truncate(start);
        self.pos += 1;
        Ok(())
    }

    // Return whether the string contains escapes. Only escaped *keys* need
    // decoding; string values cannot contain structural tokens or numbers.
    fn string(&mut self) -> Result<bool, Issue> {
        self.pos += 1;
        let mut escaped = false;
        let bytes = self.input.as_bytes();
        while let Some(&byte) = bytes.get(self.pos) {
            self.pos += 1;
            match byte {
                b'"' => return Ok(escaped),
                b'\\' => {
                    self.pos += 1;
                    escaped = true;
                }
                _ => {}
            }
        }
        Err(self.invalid())
    }

    // Serde correctly rounds a literal such as -1e-400 to -0. By then a
    // zero capacity and a lost requirement would be indistinguishable.
    fn number(&mut self) -> Result<(), Issue> {
        let start = self.pos;
        let bytes = self.input.as_bytes();
        while matches!(
            bytes.get(self.pos),
            Some(b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
        ) {
            self.pos += 1;
        }
        let token = &self.input[start..self.pos];
        // Value falls back to f64 on integer overflow. Both the first
        // positive and the first negative overflow need at least 20 bytes.
        // Check just these tokens with the same policy as row annotations.
        if self.exact_integers && token.len() >= 20 && !token.contains(['.', 'e', 'E']) {
            metatorio_json::parse_native(token).map_err(|e| Issue::Invalid(e.to_string()))?;
        }
        if (token.len() > 320 || token.contains(['e', 'E']))
            && token.parse::<f64>() == Ok(0.)
            && token
                .split(['e', 'E'])
                .next()
                .unwrap()
                .bytes()
                .any(|b| matches!(b, b'1'..=b'9'))
        {
            return Err(Issue::Invalid(format!(
                "工程文件第 {} 字节处的非零数值下溢为零，请调整单位",
                start + 1
            )));
        }
        Ok(())
    }
}
