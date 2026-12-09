//! PyYAML-compatible YAML emitter for lifecycle state files.
//!
//! Rust writes state files that must be byte-compatible with what the
//! Python implementation produces via `yaml.safe_dump(model_dump())`:
//!
//! - keys sorted alphabetically (PyYAML `sort_keys=True` default),
//! - sets encoded as `!!set` mappings with `null` values (`a: null`,
//!   empty set as `!!set {}`),
//! - `None` emitted as `null`,
//! - block style with indent 2, width 80, indentless sequences under
//!   mapping keys,
//! - plain scalars when safe, single-quoted when not (PyYAML would
//!   resolve `yes`-like scalars to bool), double-quoted with `\xNN`
//!   escapes when single-quoted is impossible (tabs, non-ASCII with
//!   `allow_unicode` off, control chars),
//! - folding of long plain/single-quoted scalars at width 80.
//!
//! The `Value` model is a JSON-like dynamic value so the encoder can
//! handle the full state payload space (nested dicts, sets, nulls, and
//! arbitrary strings from plugin `assets`).
//!
//! The algorithm mirrors PyYAML's `Emitter` state machine restricted to
//! the shapes the state codec produces: no anchors, no flow collections
//! except the empty `{}` / `[]` / `!!set {}`, and the only explicit tag
//! is `!!set`.

/// A JSON-like value mirroring what `model_dump()` produces.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Seq(Vec<Value>),
    Map(Vec<(String, Value)>),
    /// A set, emitted as a `!!set` mapping with null values.
    Set(Vec<String>),
}

impl Value {
    pub fn map(entries: Vec<(&str, Value)>) -> Value {
        Value::Map(
            entries
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        )
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::Str(s.to_string())
    }
}

impl From<String> for Value {
    fn from(s: String) -> Value {
        Value::Str(s)
    }
}

impl From<i64> for Value {
    fn from(i: i64) -> Value {
        Value::Int(i)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}

impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(v: Vec<T>) -> Value {
        Value::Seq(v.into_iter().map(Into::into).collect())
    }
}

/// Convert an emitter Value into its JSON equivalent (for state
/// property comparisons against JSON snapshots).
pub fn to_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::Int(i) => serde_json::Value::Number((*i).into()),
        Value::Float(f) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        Value::Str(s) => serde_json::Value::String(s.clone()),
        Value::Seq(items) => serde_json::Value::Array(items.iter().map(to_json).collect()),
        Value::Map(entries) => {
            let mut map = serde_json::Map::new();
            for (k, v) in entries {
                map.insert(k.clone(), to_json(v));
            }
            serde_json::Value::Object(map)
        }
        Value::Set(items) => serde_json::Value::Array(
            items
                .iter()
                .map(|s| serde_json::Value::String(s.clone()))
                .collect(),
        ),
    }
}

/// Serialize a value to YAML bytes matching `yaml.safe_dump` output
/// (including the document-terminating newline).
pub fn to_yaml(value: &Value) -> String {
    let mut emitter = Emitter::new();
    emitter.emit_node(value, /* under_mapping_key */ false);
    let mut out = emitter.out;
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// The chosen quoting style for a scalar, mirroring `choose_scalar_style`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Plain,
    SingleQuoted,
    DoubleQuoted,
}

/// Result of PyYAML's `analyze_scalar`, restricted to what the state
/// payload can contain.
#[derive(Debug, Default)]
struct ScalarAnalysis {
    empty: bool,
    multiline: bool,
    allow_block_plain: bool,
    allow_single_quoted: bool,
}

/// Analyze a scalar exactly as PyYAML's `Emitter.analyze_scalar` does
/// (with `allow_unicode=False`, so any non-ASCII printable counts as a
/// special character).
fn analyze_scalar(scalar: &str) -> ScalarAnalysis {
    if scalar.is_empty() {
        return ScalarAnalysis {
            empty: true,
            multiline: false,
            allow_block_plain: true,
            allow_single_quoted: true,
        };
    }

    let mut block_indicators = false;
    let mut line_breaks = false;
    let mut special_characters = false;

    let mut leading_space = false;
    let mut leading_break = false;
    let mut trailing_space = false;
    let mut trailing_break = false;
    let mut break_space = false;
    let mut space_break = false;

    if scalar.starts_with("---") || scalar.starts_with("...") {
        block_indicators = true;
    }

    let chars: Vec<char> = scalar.chars().collect();
    let len = chars.len();

    // "First character or preceded by a whitespace."
    let mut preceded_by_whitespace = true;
    // "Last character or followed by a whitespace."
    let followed_by_whitespace =
        |index: usize| index + 1 >= len || is_break_space(chars[index + 1]);

    let mut previous_space = false;
    let mut previous_break = false;

    for (index, &ch) in chars.iter().enumerate() {
        if index == 0 {
            if "#,[]{}&*!|>'\"%@`".contains(ch) {
                block_indicators = true;
            }
            if (ch == '?' || ch == ':') && followed_by_whitespace(index) {
                block_indicators = true;
            }
            if ch == '-' && followed_by_whitespace(index) {
                block_indicators = true;
            }
        } else {
            ",?[]{}".contains(ch);
            if ch == ':' && followed_by_whitespace(index) {
                block_indicators = true;
            }
            if ch == '#' && preceded_by_whitespace {
                block_indicators = true;
            }
        }

        if is_line_break(ch) {
            line_breaks = true;
        }
        if !(ch == '\n' || ('\u{20}'..='\u{7E}').contains(&ch)) {
            // With allow_unicode=False, even printable non-ASCII counts as
            // special; anything else (control chars) is special regardless.
            special_characters = true;
        }

        if ch == ' ' {
            if index == 0 {
                leading_space = true;
            }
            if index == len - 1 {
                trailing_space = true;
            }
            if previous_break {
                break_space = true;
            }
            previous_space = true;
            previous_break = false;
        } else if is_line_break(ch) {
            if index == 0 {
                leading_break = true;
            }
            if index == len - 1 {
                trailing_break = true;
            }
            if previous_space {
                space_break = true;
            }
            previous_space = false;
            previous_break = true;
        } else {
            previous_space = false;
            previous_break = false;
        }

        preceded_by_whitespace = is_break_space(ch);
    }

    // allow_flow_plain is tracked in PyYAML but unused here: this emitter
    // never produces flow collections, so block-plain is the only plain
    // style that matters. Kept as a comment to document the divergence.
    let mut allow_block_plain = true;
    let mut allow_single_quoted = true;

    if leading_space || leading_break || trailing_space || trailing_break {
        allow_block_plain = false;
    }

    if break_space {
        allow_block_plain = false;
        allow_single_quoted = false;
    }

    if space_break || special_characters {
        allow_block_plain = false;
        allow_single_quoted = false;
    }

    if line_breaks {
        allow_block_plain = false;
    }

    if block_indicators {
        allow_block_plain = false;
    }

    ScalarAnalysis {
        empty: false,
        multiline: line_breaks,
        allow_block_plain,
        allow_single_quoted,
    }
}

fn is_line_break(ch: char) -> bool {
    ch == '\n' || ch == '\u{85}' || ch == '\u{2028}' || ch == '\u{2029}'
}

fn is_break_space(ch: char) -> bool {
    ch == '\0' || ch == ' ' || ch == '\t' || ch == '\r' || is_line_break(ch)
}

/// Does this string resolve to a non-string tag under PyYAML's 1.1
/// implicit typing (bool/int/float/null/timestamp/merge/value)? Plain
/// style is forbidden for such scalars — PyYAML must quote them so they
/// round-trip as strings.
fn resolves_to_non_string(scalar: &str) -> bool {
    let s = scalar;
    if s.is_empty() {
        return true; // empty resolves to null
    }
    if matches!(s, "~" | "null" | "Null" | "NULL") {
        return true;
    }
    // bool (PyYAML 1.1 resolver; single-letter y/Y/n/N are NOT bool)
    if matches!(
        s,
        "yes"
            | "Yes"
            | "YES"
            | "no"
            | "No"
            | "NO"
            | "true"
            | "True"
            | "TRUE"
            | "false"
            | "False"
            | "FALSE"
            | "on"
            | "On"
            | "ON"
            | "off"
            | "Off"
            | "OFF"
    ) {
        return true;
    }
    if resolves_to_int(s) || resolves_to_float(s) || resolves_to_timestamp(s) {
        return true;
    }
    if s == "<<" || s == "=" {
        return true;
    }
    false
}

fn resolves_to_int(s: &str) -> bool {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    // binary
    if let Some(rest) = body.strip_prefix("0b") {
        return !rest.is_empty() && rest.chars().all(|c| matches!(c, '0' | '1' | '_'));
    }
    // hex
    if let Some(rest) = body.strip_prefix("0x") {
        return !rest.is_empty() && rest.chars().all(|c| c.is_ascii_hexdigit() || c == '_');
    }
    // octal: 0 followed by octal digits/underscores
    if let Some(rest) = body.strip_prefix('0') {
        if !rest.is_empty() && rest.chars().all(|c| ('0'..='7').contains(&c) || c == '_') {
            return true;
        }
        return false;
    }
    // decimal: 0 | [1-9][0-9_]* | [1-9][0-9_]*(:[0-5]?[0-9])+
    if body == "0" {
        return true;
    }
    sexagesimal_or_decimal(body)
}

/// Match `[1-9][0-9_]*(:[0-5]?[0-9])+` or plain `[1-9][0-9_]*`.
fn sexagesimal_or_decimal(body: &str) -> bool {
    let mut chars = body.chars().peekable();
    match chars.peek() {
        Some(c) if c.is_ascii_digit() && *c != '0' => {}
        _ => return false,
    }
    chars.next();
    // consume [0-9_]*
    while let Some(c) = chars.peek() {
        if c.is_ascii_digit() || *c == '_' {
            chars.next();
        } else {
            break;
        }
    }
    if chars.peek().is_none() {
        return true;
    }
    // sexagesimal suffix: one or more `:[0-5]?[0-9]` groups
    while chars.peek() == Some(&':') {
        chars.next();
        // optional [0-5]
        if chars.peek().is_some_and(|c| ('0'..='5').contains(c)) {
            chars.next();
        }
        match chars.next() {
            Some(c) if c.is_ascii_digit() => {}
            _ => return false,
        }
    }
    chars.peek().is_none()
}

fn resolves_to_float(s: &str) -> bool {
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    if let Some(rest) = body.strip_prefix('.') {
        if matches!(rest, "inf" | "Inf" | "INF" | "nan" | "NaN" | "NAN") {
            return true;
        }
        return false;
    }
    // split exponent: PyYAML requires [eE][-+]digits for floats
    let (mantissa, exponent) = match body.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e)),
        None => (body, None),
    };
    if let Some(exp) = exponent {
        let valid = matches!(exp.chars().next(), Some('+' | '-'))
            && exp.chars().skip(1).all(|c| c.is_ascii_digit())
            && exp.len() > 1;
        if !valid {
            return false;
        }
    }
    // mantissa: (\d[\d_]*)\.\d[\d_]*  |  \d[\d_]*(:[0-5]?[0-9])+\.\d[\d_]*
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => (i, f),
        None => return false,
    };
    let digits_underscore =
        |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '_');
    // int part may be empty only for forms like ".5" — but PyYAML's float
    // regex requires either `\d[\d_]*\.` or `\.\d`, i.e. at least one digit
    // on one side of the dot.
    let int_ok = int_part.is_empty() || digits_underscore(int_part);
    let frac_ok = !frac_part.is_empty()
        && frac_part.chars().next().is_some_and(|c| c.is_ascii_digit())
        && frac_part.chars().all(|c| c.is_ascii_digit() || c == '_');
    int_ok && frac_ok
}

fn resolves_to_timestamp(s: &str) -> bool {
    let b = s.as_bytes();
    // 4-2-2 date; the full timestamp forms are irrelevant for state data
    // (states carry no timestamps in strings) but the date-only form must
    // be matched because e.g. "2021-01-01" would otherwise load as a date.
    if b.len() < 10 {
        return false;
    }
    b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2].is_ascii_digit()
        && b[3].is_ascii_digit()
        && b[4] == b'-'
        && b[5].is_ascii_digit()
        && b[6].is_ascii_digit()
        && b[7] == b'-'
        && b[8].is_ascii_digit()
        && b[9].is_ascii_digit()
}

/// Choose the emission style, mirroring `choose_scalar_style` for our
/// restricted emitter (implicit plain preferred, then single, then double).
fn style_for_scalar(scalar: &str, is_key: bool) -> Style {
    let analysis = analyze_scalar(scalar);
    if analysis.empty {
        // '' as a key or value: single-quoted (PyYAML emits '')
        return Style::SingleQuoted;
    }
    if analysis.multiline {
        // multiline plain is never allowed; multiline single-quoted is
        // allowed for values but NOT for simple keys (PyYAML's
        // check_simple_key rejects multiline scalars, so a multiline key
        // would be a complex '?' key — our keys are never multiline, but
        // guard anyway).
        if analysis.allow_single_quoted && !is_key {
            return Style::SingleQuoted;
        }
        return Style::DoubleQuoted;
    }
    if analysis.allow_block_plain && !resolves_to_non_string(scalar) {
        return Style::Plain;
    }
    if analysis.allow_single_quoted {
        return Style::SingleQuoted;
    }
    Style::DoubleQuoted
}

/// Emitter state mirroring PyYAML's block-style emitter.
struct Emitter {
    out: String,
    /// Current indent; `None` at document root (PyYAML's `indent=None`).
    indents: Vec<usize>,
    indent: usize,
    column: usize,
    indention: bool,
    whitespace: bool,
    best_indent: usize,
    best_width: usize,
}

impl Emitter {
    fn new() -> Emitter {
        Emitter {
            out: String::new(),
            indents: Vec::new(),
            indent: usize::MAX, // PyYAML None
            column: 0,
            indention: true,
            whitespace: true,
            best_indent: 2,
            best_width: 80,
        }
    }

    fn write_line_break(&mut self) {
        self.out.push('\n');
        self.column = 0;
        self.indention = true;
        self.whitespace = true;
    }

    fn write_indent(&mut self) {
        let indent = if self.indent == usize::MAX {
            0
        } else {
            self.indent
        };
        if !self.indention || self.column > indent || (self.column == indent && !self.whitespace) {
            self.write_line_break();
        }
        if self.column < indent {
            self.whitespace = true;
            let pad = indent - self.column;
            self.out.push_str(&" ".repeat(pad));
            self.column = indent;
        }
    }

    fn write_indicator(&mut self, indicator: &str, need_whitespace: bool) {
        self.write_indicator_full(indicator, need_whitespace, false)
    }

    /// PyYAML's write_indicator: `whitespace` becomes the flag value and
    /// `indention` is ANDed with it — a `true` keeps the cursor logically
    /// "at indentation", which is what lets a block mapping start inline
    /// after `- ` or `? `.
    fn write_indicator_full(&mut self, indicator: &str, need_whitespace: bool, indention: bool) {
        let data = if self.whitespace || !need_whitespace {
            indicator.to_string()
        } else {
            format!(" {indicator}")
        };
        self.whitespace = false;
        self.indention = self.indention && indention;
        self.column += data.len();
        self.out.push_str(&data);
    }

    /// Increase the indent (`flow=false` block variant).
    fn increase_indent(&mut self, indentless: bool) {
        self.indents.push(self.indent);
        if self.indent == usize::MAX {
            self.indent = 0;
        } else if !indentless {
            self.indent += self.best_indent;
        }
    }

    fn pop_indent(&mut self) {
        self.indent = self.indents.pop().unwrap_or(usize::MAX);
    }

    /// Emit a node; `under_mapping_key` marks a sequence directly under a
    /// mapping key (indentless block sequence).
    fn emit_node(&mut self, value: &Value, under_mapping_key: bool) {
        match value {
            Value::Map(entries) => {
                if entries.is_empty() {
                    self.write_indicator("{}", true);
                    self.whitespace = true;
                    self.indention = false;
                } else {
                    self.emit_block_mapping(entries);
                }
            }
            Value::Set(items) => self.emit_block_set(items),
            Value::Seq(items) => self.emit_block_sequence(items, under_mapping_key),
            Value::Str(s) => {
                // PyYAML's expect_scalar increases the indent by best_indent
                // around scalar writes, so folded continuations sit one level
                // deeper than the parent collection's keys.
                self.increase_indent(false);
                let style = style_for_scalar(s, false);
                self.write_scalar(s, style);
                self.pop_indent();
            }
            Value::Null => self.emit_plain_scalar("null"),
            Value::Bool(b) => self.emit_plain_scalar(if *b { "true" } else { "false" }),
            Value::Int(i) => self.emit_plain_scalar(&i.to_string()),
            Value::Float(f) => self.emit_plain_scalar(&format_float(*f)),
        }
    }

    /// Emit a non-string scalar (always plain style), with the same
    /// scalar-indent bump PyYAML applies in `expect_scalar`.
    fn emit_plain_scalar(&mut self, text: &str) {
        self.increase_indent(false);
        self.write_plain_text(text);
        self.pop_indent();
    }

    fn emit_block_mapping(&mut self, entries: &[(String, Value)]) {
        let mut sorted: Vec<&(String, Value)> = entries.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        self.increase_indent(false);
        for (key, value) in sorted {
            self.write_indent();
            let analysis = analyze_scalar(key);
            if analysis.empty || analysis.multiline {
                // Complex key: PyYAML's check_simple_key rejects empty and
                // multiline scalar keys.
                self.write_indicator_full("?", true, true);
                self.write_scalar(key, style_for_scalar(key, true));
                self.write_indent();
                self.write_indicator_full(":", true, true);
                self.emit_node(value, true);
            } else {
                // Simple key: scalar, then ':' with no leading space.
                let style = style_for_scalar(key, true);
                self.write_scalar(key, style);
                self.write_indicator(":", false);
                self.emit_node(value, true);
            }
        }
        self.pop_indent();
    }

    fn emit_block_set(&mut self, items: &[String]) {
        self.write_indicator("!!set", true);
        if items.is_empty() {
            self.write_indicator("{}", true);
            // PyYAML: after a flow {} the emitter treats it as whitespace
            // for the next indent decision.
            self.whitespace = true;
            self.indention = false;
            return;
        }
        let mut sorted: Vec<&String> = items.iter().collect();
        sorted.sort();
        self.increase_indent(false);
        for key in sorted {
            self.write_indent();
            let style = style_for_scalar(key, true);
            self.write_scalar(key, style);
            self.write_indicator(":", false);
            self.emit_node(&Value::Null, true);
        }
        self.pop_indent();
    }

    fn emit_block_sequence(&mut self, items: &[Value], under_mapping_key: bool) {
        if items.is_empty() {
            self.write_indicator("[]", true);
            self.whitespace = true;
            self.indention = false;
            return;
        }
        // Sequences directly under a mapping key are indentless
        // (expect_block_sequence: indentless = mapping_context && !indention).
        let indentless = under_mapping_key;
        self.increase_indent(indentless);
        for item in items {
            self.write_indent();
            // Sequence-item indicators carry indention=true so a mapping
            // starting on the same line ("- FOO: bar") is emitted inline.
            self.write_indicator_full("-", true, true);
            self.emit_node(item, false);
        }
        self.pop_indent();
    }

    fn write_scalar(&mut self, text: &str, style: Style) {
        match style {
            // The plain writer adds the separating space itself (PyYAML's
            // write_plain), so no manual space here.
            Style::Plain => self.write_plain_text(text),
            Style::SingleQuoted => self.write_single_quoted(text),
            Style::DoubleQuoted => self.write_double_quoted(text),
        }
    }

    /// Plain scalar text with PyYAML's width-80 folding at spaces. Mirrors
    /// `write_plain`: emits the separating space itself when the cursor
    /// isn't at whitespace.
    fn write_plain_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if !self.whitespace {
            self.out.push(' ');
            self.column += 1;
        }
        self.whitespace = false;
        self.indention = false;

        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        let mut spaces = false;
        let mut start = 0usize;
        let mut end = 0usize;
        while end <= len {
            let ch = if end < len { Some(chars[end]) } else { None };
            if spaces {
                if ch != Some(' ') {
                    if start + 1 == end && self.column > self.best_width && start != 0 && end != len
                    {
                        self.write_indent();
                        self.whitespace = false;
                        self.indention = false;
                    } else {
                        let data: String = chars[start..end].iter().collect();
                        self.column += data.chars().count();
                        self.out.push_str(&data);
                    }
                    start = end;
                }
            } else if ch.is_none() || ch == Some(' ') {
                let data: String = chars[start..end].iter().collect();
                self.column += data.chars().count();
                self.out.push_str(&data);
                start = end;
            }
            if let Some(c) = ch {
                spaces = c == ' ';
            }
            end += 1;
        }
    }

    fn write_single_quoted(&mut self, text: &str) {
        self.write_indicator("'", true);
        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        let mut spaces = false;
        let mut breaks = false;
        let mut start = 0usize;
        let mut end = 0usize;
        while end <= len {
            let ch = if end < len { Some(chars[end]) } else { None };
            if spaces {
                if ch != Some(' ') {
                    if start + 1 == end && self.column > self.best_width && start != 0 && end != len
                    {
                        self.write_indent();
                    } else {
                        let data: String = chars[start..end].iter().collect();
                        self.column += data.chars().count();
                        self.out.push_str(&data);
                    }
                    start = end;
                }
            } else if breaks {
                if ch.is_none() || !is_line_break(ch.unwrap()) {
                    // PyYAML writes an extra break when the run starts with
                    // '\n', then one per break char — this is what produces
                    // the blank line in folded multiline scalars.
                    if chars[start] == '\n' {
                        self.write_line_break();
                    }
                    for br in &chars[start..end] {
                        if is_line_break(*br) {
                            self.write_line_break();
                        }
                    }
                    self.write_indent();
                    start = end;
                }
            } else {
                if (ch.is_none()
                    || ch == Some(' ')
                    || is_line_break(ch.unwrap())
                    || ch == Some('\''))
                    && start < end
                {
                    let data: String = chars[start..end].iter().collect();
                    self.column += data.chars().count();
                    self.out.push_str(&data);
                    start = end;
                }
                if ch == Some('\'') {
                    self.out.push_str("''");
                    self.column += 2;
                    start = end + 1;
                }
            }
            if let Some(c) = ch {
                spaces = c == ' ';
                breaks = is_line_break(c);
            }
            end += 1;
        }
        self.write_indicator("'", false);
    }

    fn write_double_quoted(&mut self, text: &str) {
        self.write_indicator("\"", true);
        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        let mut start = 0usize;
        let mut end = 0usize;
        while end <= len {
            let ch = if end < len { Some(chars[end]) } else { None };
            // PyYAML: `ch is None or ch in '"\\\x85\u2028\u2029\uFEFF' or
            // not printable` — the None case flushes the final segment.
            let needs_escape = match ch {
                None => true,
                Some(c) => {
                    c == '"'
                        || c == '\\'
                        || c == '\u{85}'
                        || c == '\u{2028}'
                        || c == '\u{2029}'
                        || !('\u{20}'..='\u{7E}').contains(&c)
                }
            };
            if needs_escape {
                if start < end {
                    let data: String = chars[start..end].iter().collect();
                    self.column += data.chars().count();
                    self.out.push_str(&data);
                }
                if let Some(c) = ch {
                    let data = escape_char(c);
                    self.column += data.chars().count();
                    self.out.push_str(&data);
                }
                start = end + 1;
            }
            // backslash line folding
            if 0 < end
                && end + 1 < len
                && (ch == Some(' ') || start >= end)
                && end >= start
                && self.column + (end.saturating_sub(start)) > self.best_width
            {
                let data: String = chars[start..end].iter().collect();
                self.column += data.chars().count() + 1;
                self.out.push_str(&data);
                self.out.push('\\');
                if start < end {
                    start = end;
                }
                self.write_indent();
                self.whitespace = false;
                self.indention = false;
                if chars.get(start) == Some(&' ') {
                    self.out.push('\\');
                    self.column += 1;
                }
            }
            end += 1;
        }
        self.write_indicator("\"", false);
    }
}

/// Format a float exactly as PyYAML's `represent_float` does.
fn format_float(f: f64) -> String {
    if f.is_nan() {
        return ".nan".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 { ".inf" } else { "-.inf" }.to_string();
    }
    let repr = format!("{f}").to_lowercase();
    if !repr.contains('.') && repr.contains('e') {
        // e.g. 1e17 -> 1.0e17
        return repr.replacen('e', ".0e", 1);
    }
    repr
}

fn escape_char(c: char) -> String {
    match c {
        '\0' => "\\0".to_string(),
        '\u{7}' => "\\a".to_string(),
        '\u{8}' => "\\b".to_string(),
        '\t' => "\\t".to_string(),
        '\n' => "\\n".to_string(),
        '\u{b}' => "\\v".to_string(),
        '\u{c}' => "\\f".to_string(),
        '\r' => "\\r".to_string(),
        '\u{1b}' => "\\e".to_string(),
        '"' => "\\\"".to_string(),
        '\\' => "\\\\".to_string(),
        '\u{85}' => "\\N".to_string(),
        '\u{a0}' => "\\_".to_string(),
        '\u{2028}' => "\\L".to_string(),
        '\u{2029}' => "\\P".to_string(),
        _ => {
            let code = c as u32;
            if code <= 0xFF {
                format!("\\x{code:02X}")
            } else if code <= 0xFFFF {
                format!("\\u{code:04X}")
            } else {
                format!("\\U{code:08X}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaml(value: Value) -> String {
        to_yaml(&value)
    }

    #[test]
    fn empty_map() {
        assert_eq!(yaml(Value::Map(vec![])), "{}\n");
    }

    #[test]
    fn simple_map_sorted() {
        let v = Value::map(vec![("b", Value::from(1)), ("a", Value::from(2))]);
        assert_eq!(yaml(v), "a: 2\nb: 1\n");
    }

    #[test]
    fn empty_set_and_seq() {
        let v = Value::map(vec![
            ("files", Value::Set(vec![])),
            ("l", Value::Seq(vec![])),
            ("n", Value::Null),
        ]);
        assert_eq!(yaml(v), "files: !!set {}\nl: []\nn: null\n");
    }

    #[test]
    fn nonempty_set() {
        let v = Value::map(vec![("files", Value::Set(vec!["a".into(), "b".into()]))]);
        assert_eq!(yaml(v), "files: !!set\n  a: null\n  b: null\n");
    }

    #[test]
    fn yes_like_quoted() {
        let v = Value::map(vec![("k", Value::from("yes"))]);
        assert_eq!(yaml(v), "k: 'yes'\n");
    }

    #[test]
    fn y_not_bool() {
        let v = Value::map(vec![("k", Value::from("y"))]);
        assert_eq!(yaml(v), "k: y\n");
    }

    #[test]
    fn tab_double_quoted() {
        let v = Value::map(vec![("k", Value::from("tab\there"))]);
        assert_eq!(yaml(v), "k: \"tab\\there\"\n");
    }

    #[test]
    fn non_ascii_double_quoted() {
        let v = Value::map(vec![("k", Value::from("café"))]);
        assert_eq!(yaml(v), "k: \"caf\\xE9\"\n");
    }

    #[test]
    fn numeric_strings_quoted() {
        for (s, want) in [
            ("0755", "'0755'"),
            ("0x1f", "'0x1f'"),
            ("1_000", "'1_000'"),
            ("+12", "'+12'"),
            ("12", "'12'"),
            ("1e3", "1e3"),
            ("1.5e-3", "'1.5e-3'"),
        ] {
            let v = Value::map(vec![("k", Value::from(s))]);
            assert_eq!(yaml(v), format!("k: {want}\n"), "for {s:?}");
        }
    }

    #[test]
    fn fold_long_plain() {
        let text = "word ".repeat(30);
        let v = Value::map(vec![("k", Value::from(text.trim_end()))]);
        let out = yaml(v);
        // Expected bytes captured from `yaml.safe_dump({"k": "word "*30})`.
        // Note: PyYAML folds after the column passes 80, so folded first
        // lines may exceed the width.
        assert_eq!(
            out,
            "k: word word word word word word word word word word word word word word word word\n  word word word word word word word word word word word word word word\n"
        );
    }

    #[test]
    fn indentless_sequence() {
        let v = Value::map(vec![(
            "l",
            Value::Seq(vec![Value::from("a"), Value::from("b")]),
        )]);
        assert_eq!(yaml(v), "l:\n- a\n- b\n");
    }

    #[test]
    fn nested_map_indent() {
        let v = Value::map(vec![(
            "toplevel",
            Value::map(vec![("dee", Value::map(vec![("key", Value::from("v"))]))]),
        )]);
        assert_eq!(yaml(v), "toplevel:\n  dee:\n    key: v\n");
    }

    #[test]
    fn seq_of_maps() {
        let v = Value::map(vec![(
            "l",
            Value::Seq(vec![
                Value::map(vec![("FOO", Value::from("bar"))]),
                Value::map(vec![("BAZ", Value::from("quux"))]),
            ]),
        )]);
        assert_eq!(yaml(v), "l:\n- FOO: bar\n- BAZ: quux\n");
    }

    #[test]
    fn empty_string_quoted() {
        let v = Value::map(vec![("k", Value::from(""))]);
        assert_eq!(yaml(v), "k: ''\n");
    }

    #[test]
    fn empty_key_complex() {
        // An empty key gets the '?' complex-key treatment in PyYAML.
        let v = Value::map(vec![("a", Value::from("x")), ("", Value::from("empty"))]);
        let out = yaml(v);
        assert_eq!(out, "? ''\n: empty\na: x\n");
    }

    #[test]
    fn floats() {
        let v = Value::map(vec![("x", Value::Float(1.5)), ("y", Value::Float(0.1))]);
        assert_eq!(yaml(v), "x: 1.5\ny: 0.1\n");
    }

    #[test]
    fn special_first_chars() {
        for (s, want) in [
            ("*", "'*'"),
            ("#x", "'#x'"),
            ("@x", "'@x'"),
            ("!x", "'!x'"),
            ("|x", "'|x'"),
            (">x", "'>x'"),
            ("'x", "'''x'"),
            ("---", "'---'"),
            ("...", "'...'"),
            ("~", "'~'"),
            ("-x", "-x"),   // '-' not followed by whitespace
            (":x", ":x"),   // ':' not followed by whitespace
            ("x:", "'x:'"), // trailing ':' IS followed-by-ws
            ("a: b", "'a: b'"),
        ] {
            let v = Value::map(vec![("k", Value::from(s))]);
            assert_eq!(yaml(v), format!("k: {want}\n"), "for {s:?}");
        }
    }

    #[test]
    fn multiline_value_single_quoted() {
        let v = Value::map(vec![("k", Value::from("line1\nline2"))]);
        assert_eq!(yaml(v), "k: 'line1\n\n  line2'\n");
    }

    #[test]
    fn trailing_newline_value() {
        let v = Value::map(vec![("k", Value::from("line\n"))]);
        assert_eq!(yaml(v), "k: 'line\n\n  '\n");
    }

    #[test]
    fn fold_in_nested_map() {
        let text: String = "x ".repeat(40);
        let v = Value::map(vec![(
            "a",
            Value::map(vec![(
                "b",
                Value::map(vec![("c", Value::from(text.trim_end()))]),
            )]),
        )]);
        let out = yaml(v);
        // Expected bytes captured from
        // `yaml.safe_dump({'a': {'b': {'c': ('x '*40).rstrip()}}})`.
        assert_eq!(
            out,
            "a:\n  b:\n    c: x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x x\n      x x\n"
        );
    }

    #[test]
    fn set_with_special_keys() {
        let v = Value::map(vec![(
            "files",
            Value::Set(vec!["a b".into(), "x:y".into(), "yes".into()]),
        )]);
        // Captured from PyYAML: space/colon inside set keys stays plain;
        // only bool-like and empty keys are quoted.
        assert_eq!(
            yaml(v),
            "files: !!set\n  a b: null\n  x:y: null\n  'yes': null\n"
        );
    }

    #[test]
    fn control_chars_escaped() {
        let v = Value::map(vec![("k", Value::from("a\rb"))]);
        assert_eq!(yaml(v), "k: \"a\\rb\"\n");
        let v = Value::map(vec![("k", Value::from("\0"))]);
        assert_eq!(yaml(v), "k: \"\\0\"\n");
    }
}
