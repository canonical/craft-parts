//! Lifecycle state models and their YAML codec.
//!
//! Mirrors the state classes in `craft_parts/state_manager/`:
//! `MigrationState`, `StepState` (abstract), `PullState`, `OverlayState`,
//! `BuildState`, `StageState`, `PrimeState`, and the load/write contract
//! of `craft_parts.state_manager.states`.
//!
//! On-disk format (verified against the Python implementation and pinned
//! by golden fixtures): `yaml.safe_dump(state.model_dump())` — underscore
//! field names, alphabetical key order, `!!set` for path sets, explicit
//! `null`s. Loading is lenient: both hyphenated aliases (`part-properties`)
//! and field names (`part_properties`) are accepted, extra keys ignored,
//! and YAML sequences coerce into sets.

use crate::project_vars::ProjectOptions;
use crate::steps::Step;
use crate::yaml_emitter::{Value, to_yaml};

/// Files and directories migrated.
///
/// Mirrors `craft_parts.state_manager.step_state.MigrationContents`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MigrationContents {
    pub files: Vec<String>,
    pub directories: Vec<String>,
}

impl MigrationContents {
    pub fn to_value(&self) -> Value {
        Value::map(vec![
            ("directories", path_set(&self.directories)),
            ("files", path_set(&self.files)),
        ])
    }
}

/// State information collected when migrating steps.
///
/// Mirrors `craft_parts.state_manager.step_state.MigrationState`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MigrationState {
    pub partition: Option<String>,
    pub files: Vec<String>,
    pub directories: Vec<String>,
    pub partitions_contents: Vec<(String, MigrationContents)>,
    /// `part_properties` (dict of the part's marshaled spec).
    pub part_properties: Vec<(String, Value)>,
    pub project_options: ProjectOptions,
}

impl MigrationState {
    pub fn base_fields(&self) -> Vec<(&'static str, Value)> {
        let mut partitions_contents: Vec<(String, Value)> = self
            .partitions_contents
            .iter()
            .map(|(name, contents)| (name.clone(), contents.to_value()))
            .collect();
        partitions_contents.sort_by(|a, b| a.0.cmp(&b.0));

        vec![
            (
                "partition",
                match &self.partition {
                    Some(p) => Value::Str(p.clone()),
                    None => Value::Null,
                },
            ),
            ("files", path_set(&self.files)),
            ("directories", path_set(&self.directories)),
            (
                "partitions_contents",
                if partitions_contents.is_empty() {
                    Value::Map(vec![])
                } else {
                    Value::Map(partitions_contents)
                },
            ),
            (
                "part_properties",
                if self.part_properties.is_empty() {
                    Value::Map(vec![])
                } else {
                    Value::Map(self.part_properties.clone())
                },
            ),
            ("project_options", self.project_options.marshal()),
        ]
    }
}

/// Encode a set of path strings as a `!!set` Value.
fn path_set(items: &[String]) -> Value {
    Value::Set(items.to_vec())
}

/// A step state of any concrete step type.
///
/// Rust's planner/executor construct and consume these; the concrete kind
/// is determined by the step the state belongs to, mirroring how Python
/// maps Step -> state class in `states.load_step_state`.
#[derive(Debug, Clone, PartialEq)]
pub enum StepStateData {
    Pull(PullState),
    Overlay(OverlayState),
    Build(BuildState),
    Stage(StageState),
    Prime(PrimeState),
}

impl StepStateData {
    /// The step this state belongs to.
    pub fn step(&self) -> Step {
        match self {
            StepStateData::Pull(_) => Step::Pull,
            StepStateData::Overlay(_) => Step::Overlay,
            StepStateData::Build(_) => Step::Build,
            StepStateData::Stage(_) => Step::Stage,
            StepStateData::Prime(_) => Step::Prime,
        }
    }

    /// Access the common base fields.
    pub fn base(&self) -> &MigrationState {
        match self {
            StepStateData::Pull(s) => &s.base,
            StepStateData::Overlay(s) => &s.base,
            StepStateData::Build(s) => &s.base,
            StepStateData::Stage(s) => &s.base,
            StepStateData::Prime(s) => &s.base,
        }
    }

    pub fn base_mut(&mut self) -> &mut MigrationState {
        match self {
            StepStateData::Pull(s) => &mut s.base,
            StepStateData::Overlay(s) => &mut s.base,
            StepStateData::Build(s) => &mut s.base,
            StepStateData::Stage(s) => &mut s.base,
            StepStateData::Prime(s) => &mut s.base,
        }
    }

    /// Serialize to the exact on-disk YAML bytes.
    pub fn to_yaml(&self) -> String {
        let base = self.base();
        let mut fields = base.base_fields();
        match self {
            StepStateData::Pull(s) => {
                fields.push(("assets", json_map_to_value(&s.assets)));
                fields.push(("outdated_dirs", string_list(&s.outdated_dirs)));
                fields.push(("outdated_files", string_list(&s.outdated_files)));
            }
            StepStateData::Overlay(_) => {}
            StepStateData::Build(s) => {
                fields.push(("assets", json_map_to_value(&s.assets)));
                fields.push((
                    "overlay_hash",
                    match &s.overlay_hash {
                        Some(h) => Value::Str(h.clone()),
                        None => Value::Null,
                    },
                ));
            }
            StepStateData::Stage(s) => {
                fields.push(("backstage_files", path_set(&s.backstage_files)));
                fields.push(("backstage_directories", path_set(&s.backstage_directories)));
                fields.push((
                    "overlay_hash",
                    match &s.overlay_hash {
                        Some(h) => Value::Str(h.clone()),
                        None => Value::Null,
                    },
                ));
            }
            StepStateData::Prime(s) => {
                fields.push(("dependency_paths", Value::Set(s.dependency_paths.clone())));
                fields.push((
                    "primed_stage_packages",
                    Value::Set(s.primed_stage_packages.clone()),
                ));
            }
        }
        to_yaml(&Value::Map(
            fields
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        ))
    }

    /// Deserialize from parsed YAML data (lenient: aliases, sets-as-
    /// sequences, extra keys tolerated).
    pub fn from_yaml_data(
        step: Step,
        data: &yaml_value::YamlValue,
    ) -> Result<StepStateData, String> {
        let base = migration_state_from_data(data)?;
        match step {
            Step::Pull => Ok(StepStateData::Pull(PullState {
                base,
                assets: get_json_map(data, "assets"),
                outdated_dirs: get_string_list(data, "outdated_dirs"),
                outdated_files: get_string_list(data, "outdated_files"),
            })),
            Step::Overlay => Ok(StepStateData::Overlay(OverlayState { base })),
            Step::Build => Ok(StepStateData::Build(BuildState {
                base,
                assets: get_json_map(data, "assets"),
                overlay_hash: get_string_field(data, "overlay_hash"),
            })),
            Step::Stage => Ok(StepStateData::Stage(StageState {
                base,
                backstage_files: get_path_set(data, "backstage_files"),
                backstage_directories: get_path_set(data, "backstage_directories"),
                overlay_hash: get_string_field(data, "overlay_hash"),
            })),
            Step::Prime => Ok(StepStateData::Prime(PrimeState {
                base,
                dependency_paths: get_string_set(data, "dependency_paths"),
                primed_stage_packages: get_string_set(data, "primed_stage_packages"),
            })),
        }
    }
}

/// Pull state: assets and outdated source reports.
#[derive(Debug, Clone, PartialEq)]
pub struct PullState {
    pub base: MigrationState,
    /// Plugin/source assets (arbitrary JSON-like data). Python's field is
    /// `assets: dict[str, Any] = {}` — the dump is always a mapping.
    pub assets: serde_json::Map<String, serde_json::Value>,
    pub outdated_dirs: Option<Vec<String>>,
    pub outdated_files: Option<Vec<String>>,
}

/// Overlay state: no step-specific fields.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayState {
    pub base: MigrationState,
}

/// Build state: assets including the machine manifest, and the overlay hash.
#[derive(Debug, Clone, PartialEq)]
pub struct BuildState {
    pub base: MigrationState,
    pub assets: serde_json::Map<String, serde_json::Value>,
    pub overlay_hash: Option<String>,
}

/// Stage state: backstage tracking and the overlay hash.
#[derive(Debug, Clone, PartialEq)]
pub struct StageState {
    pub base: MigrationState,
    pub backstage_files: Vec<String>,
    pub backstage_directories: Vec<String>,
    pub overlay_hash: Option<String>,
}

/// Prime state: dependency paths and primed stage packages.
#[derive(Debug, Clone, PartialEq)]
pub struct PrimeState {
    pub base: MigrationState,
    pub dependency_paths: Vec<String>,
    pub primed_stage_packages: Vec<String>,
}

/// Convert a JSON object into an emitter Value (always a mapping).
fn json_map_to_value(map: &serde_json::Map<String, serde_json::Value>) -> Value {
    Value::Map(
        map.iter()
            .map(|(k, v)| (k.clone(), json_to_value(v)))
            .collect(),
    )
}

/// Convert an arbitrary JSON value into an emitter Value.
fn json_to_value(json: &serde_json::Value) -> Value {
    match json {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Int(i)
            } else {
                Value::Float(n.as_f64().unwrap_or(0.0))
            }
        }
        serde_json::Value::String(s) => Value::Str(s.clone()),
        serde_json::Value::Array(items) => Value::Seq(items.iter().map(json_to_value).collect()),
        serde_json::Value::Object(map) => Value::Map(
            map.iter()
                .map(|(k, v)| (k.clone(), json_to_value(v)))
                .collect(),
        ),
    }
}

fn string_list(items: &Option<Vec<String>>) -> Value {
    match items {
        None => Value::Null,
        Some(list) => Value::Seq(list.iter().map(|s| Value::Str(s.clone())).collect()),
    }
}

// ---------------------------------------------------------------------------
// Deserialization helpers (lenient, mirroring pydantic's populate_by_name,
// extra="ignore", and set coercion).
// ---------------------------------------------------------------------------

/// A parsed YAML value (subset needed for state files).
pub mod yaml_value {
    #[derive(Debug, Clone, PartialEq)]
    pub enum YamlValue {
        Null,
        Bool(bool),
        Int(i64),
        Float(f64),
        Str(String),
        Seq(Vec<YamlValue>),
        Map(Vec<(String, YamlValue)>),
        /// A `!!set` mapping (keys with null values).
        Set(Vec<String>),
    }

    impl YamlValue {
        pub fn get(&self, key: &str) -> Option<&YamlValue> {
            match self {
                YamlValue::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
                _ => None,
            }
        }

        pub fn as_str(&self) -> Option<&str> {
            match self {
                YamlValue::Str(s) => Some(s),
                _ => None,
            }
        }

        pub fn as_bool(&self) -> Option<bool> {
            match self {
                YamlValue::Bool(b) => Some(*b),
                _ => None,
            }
        }

        pub fn is_null(&self) -> bool {
            matches!(self, YamlValue::Null)
        }

        /// Extract keys of a `!!set` or coerce a sequence into a list of
        /// strings (pydantic coerces YAML sequences into `set[Path]`).
        pub fn as_string_collection(&self) -> Option<Vec<String>> {
            match self {
                YamlValue::Set(items) => Some(items.clone()),
                YamlValue::Seq(items) => items
                    .iter()
                    .map(|item| match item {
                        YamlValue::Str(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect(),
                YamlValue::Map(entries) => {
                    // A set loaded as a plain mapping (keys -> null)
                    Some(entries.iter().map(|(k, _)| k.clone()).collect())
                }
                YamlValue::Null => Some(vec![]),
                _ => None,
            }
        }
    }

    /// Parse YAML text using a minimal YAML 1.1 subset parser sufficient
    /// for state files produced by either implementation. Falls back to
    /// error for anything outside the subset.
    pub fn parse_yaml(text: &str) -> Result<YamlValue, String> {
        let mut parser = Parser::new(text);
        parser.parse_document()
    }

    struct Parser<'a> {
        lines: Vec<&'a str>,
        pos: usize,
    }

    impl<'a> Parser<'a> {
        fn new(text: &'a str) -> Parser<'a> {
            Parser {
                lines: text.lines().collect(),
                pos: 0,
            }
        }

        fn parse_document(&mut self) -> Result<YamlValue, String> {
            // Skip empty lines
            while self.pos < self.lines.len() && self.lines[self.pos].trim().is_empty() {
                self.pos += 1;
            }
            if self.pos >= self.lines.len() {
                return Ok(YamlValue::Null);
            }
            // A document that is a bare flow collection ({}, []) or scalar
            let first = self.lines[self.pos];
            let indent = indent_of(first);
            if indent == 0 {
                if first.trim() == "{}" {
                    self.pos += 1;
                    return Ok(YamlValue::Map(vec![]));
                }
                if first.trim() == "[]" {
                    self.pos += 1;
                    return Ok(YamlValue::Seq(vec![]));
                }
                if first.trim().starts_with("- ") || first.trim() == "-" {
                    return self.parse_seq(indent);
                }
                // Could be a mapping or a single scalar
                if first.contains(':') {
                    return self.parse_map(indent);
                }
                self.pos += 1;
                return Ok(parse_scalar(first.trim()));
            }
            Err("unexpected indentation at document start".to_string())
        }

        fn parse_map(&mut self, indent: usize) -> Result<YamlValue, String> {
            let mut entries: Vec<(String, YamlValue)> = Vec::new();
            while self.pos < self.lines.len() {
                let line = self.lines[self.pos];
                if line.trim().is_empty() {
                    self.pos += 1;
                    continue;
                }
                let line_indent = indent_of(line);
                if line_indent < indent {
                    break;
                }
                if line_indent > indent {
                    return Err(format!("unexpected indent: {line:?}"));
                }
                let trimmed = line.trim();
                // nested mapping value
                if let Some((key, rest)) = split_key(trimmed) {
                    let (key, key_tag) = parse_key_and_tag(key);
                    self.pos += 1;
                    // The tag can also ride on the value ("k: !!set {}")
                    // or stand alone ("k: !!set" with nested lines).
                    let (rest, value_tag) = strip_value_tag(rest);
                    let tag = value_tag.or(key_tag);
                    let is_set_tag = tag.as_deref() == Some("set");
                    let value = if rest.is_empty() {
                        // value may be a nested structure
                        if self.pos < self.lines.len() && !self.lines[self.pos].trim().is_empty() {
                            let child = self.lines[self.pos].trim();
                            let child_is_seq = child.starts_with("- ") || child == "-";
                            let child_indent = indent_of(self.lines[self.pos]);
                            // A sequence directly under a mapping key is
                            // indentless (at the same indent as the key).
                            if child_is_seq && child_indent >= indent {
                                self.parse_seq(child_indent)?
                            } else if child_indent > indent {
                                self.parse_map(child_indent)?
                            } else {
                                YamlValue::Null
                            }
                        } else {
                            YamlValue::Null
                        }
                    } else if is_unterminated_quoted(rest) {
                        // Multi-line quoted scalar: fold continuation
                        // lines until the closing quote.
                        // YAML single-quoted folding: line breaks join
                        // with a space, empty lines fold to a newline.
                        let mut folded = rest.to_string();
                        let mut pending_break = false;
                        loop {
                            if self.pos >= self.lines.len() {
                                break;
                            }
                            let raw_next = self.lines[self.pos];
                            let next = raw_next.trim();
                            if next.is_empty() {
                                pending_break = true;
                                self.pos += 1;
                                continue;
                            }
                            // Continuation must be more indented and not a
                            // new key/sequence item.
                            let next_indent = indent_of(raw_next);
                            if next_indent <= indent
                                || next.starts_with("- ")
                                || split_key(next).is_some()
                                    && !next.starts_with('\'')
                                    && !next.starts_with('"')
                            {
                                break;
                            }
                            if pending_break {
                                folded.push('\n');
                                pending_break = false;
                            } else {
                                folded.push(' ');
                            }
                            folded.push_str(next);
                            self.pos += 1;
                            if next.ends_with('\'') || next.ends_with('"') {
                                break;
                            }
                        }
                        parse_scalar(&folded)
                    } else {
                        parse_scalar_with_tag(rest, &tag)
                    };
                    if is_set_tag {
                        // `!!set {}` (empty) or `!!set` with nested
                        // `item: null` lines — the nested map's keys are the
                        // set members.
                        match value {
                            YamlValue::Map(inner) => {
                                entries.push((
                                    key,
                                    YamlValue::Set(inner.into_iter().map(|(k, _)| k).collect()),
                                ));
                            }
                            YamlValue::Set(items) => {
                                entries.push((key, YamlValue::Set(items)));
                            }
                            YamlValue::Null => {
                                entries.push((key, YamlValue::Set(vec![])));
                            }
                            other => {
                                return Err(format!("invalid !!set value: {other:?}"));
                            }
                        }
                        continue;
                    }
                    entries.push((key, value));
                } else if trimmed.starts_with("- ") || trimmed == "-" {
                    return Err("sequence item found where mapping expected".to_string());
                } else if trimmed.starts_with("? ") {
                    // complex key
                    let Some(key_str_raw) = trimmed.strip_prefix("? ") else {
                        return Err(format!("unparseable complex key: {trimmed:?}"));
                    };
                    let key_str = key_str_raw.trim();
                    let key = parse_scalar_key(key_str);
                    self.pos += 1;
                    // expect ": value" line
                    let mut value = YamlValue::Null;
                    while self.pos < self.lines.len() {
                        let vline = self.lines[self.pos];
                        if vline.trim().is_empty() {
                            self.pos += 1;
                            continue;
                        }
                        let vtrimmed = vline.trim();
                        if vtrimmed.starts_with(':') {
                            let rest = vtrimmed.strip_prefix(':').expect("checked").trim();
                            self.pos += 1;
                            if rest.is_empty() {
                                if self.pos < self.lines.len()
                                    && !self.lines[self.pos].trim().is_empty()
                                    && indent_of(self.lines[self.pos]) > indent
                                {
                                    let child_indent = indent_of(self.lines[self.pos]);
                                    let child = self.lines[self.pos].trim();
                                    value = if child.starts_with("- ") || child == "-" {
                                        self.parse_seq(child_indent)?
                                    } else {
                                        self.parse_map(child_indent)?
                                    };
                                } else {
                                    value = YamlValue::Null;
                                }
                            } else {
                                value = parse_scalar(rest);
                            }
                            break;
                        }
                        break;
                    }
                    entries.push((key, value));
                } else {
                    return Err(format!("unparseable mapping line: {line:?}"));
                }
            }
            Ok(YamlValue::Map(entries))
        }

        fn parse_seq(&mut self, indent: usize) -> Result<YamlValue, String> {
            let mut items = Vec::new();
            while self.pos < self.lines.len() {
                let line = self.lines[self.pos];
                if line.trim().is_empty() {
                    self.pos += 1;
                    continue;
                }
                let line_indent = indent_of(line);
                if line_indent < indent {
                    break;
                }
                let trimmed = line.trim();
                if !trimmed.starts_with("- ") && trimmed != "-" {
                    break;
                }
                let rest = if trimmed == "-" { "" } else { &trimmed[2..] };
                if rest.is_empty() {
                    self.pos += 1;
                    // nested structure under the dash
                    if self.pos < self.lines.len()
                        && !self.lines[self.pos].trim().is_empty()
                        && indent_of(self.lines[self.pos]) > indent
                    {
                        let child_indent = indent_of(self.lines[self.pos]);
                        let child = self.lines[self.pos].trim();
                        if child.starts_with("- ") || child == "-" {
                            items.push(self.parse_seq(child_indent)?);
                        } else {
                            items.push(self.parse_map(child_indent)?);
                        }
                    } else {
                        items.push(YamlValue::Null);
                    }
                } else if rest.contains(':') && !rest.starts_with(['"', '\'']) {
                    // inline mapping start: "- FOO: bar" — the rest of the
                    // lines at deeper indent belong to this map. Re-parse by
                    // replacing the dash with a space.
                    let item_indent = line_indent + 2;
                    let mut map_entries: Vec<(String, YamlValue)> = Vec::new();
                    // first line: rest is "KEY: VALUE"
                    self.pos += 1;
                    if let Some((key, value_str)) = split_key(rest) {
                        let value = if value_str.is_empty() {
                            YamlValue::Null
                        } else {
                            parse_scalar(value_str)
                        };
                        map_entries.push((parse_scalar_key(key), value));
                    }
                    // subsequent lines at >= item_indent
                    while self.pos < self.lines.len() {
                        let nline = self.lines[self.pos];
                        if nline.trim().is_empty() {
                            self.pos += 1;
                            continue;
                        }
                        let nindent = indent_of(nline);
                        if nindent < item_indent {
                            break;
                        }
                        let ntrimmed = nline.trim();
                        if ntrimmed.starts_with("- ") {
                            break;
                        }
                        if let Some((key, value_str)) = split_key(ntrimmed) {
                            self.pos += 1;
                            let value = if value_str.is_empty() {
                                if self.pos < self.lines.len()
                                    && !self.lines[self.pos].trim().is_empty()
                                    && indent_of(self.lines[self.pos]) > nindent
                                {
                                    let ci = indent_of(self.lines[self.pos]);
                                    let child = self.lines[self.pos].trim();
                                    if child.starts_with("- ") || child == "-" {
                                        self.parse_seq(ci)?
                                    } else {
                                        self.parse_map(ci)?
                                    }
                                } else {
                                    YamlValue::Null
                                }
                            } else {
                                parse_scalar(value_str)
                            };
                            map_entries.push((parse_scalar_key(key), value));
                        } else {
                            return Err(format!("unparseable map-in-seq line: {nline:?}"));
                        }
                    }
                    items.push(YamlValue::Map(map_entries));
                } else {
                    self.pos += 1;
                    items.push(parse_scalar(rest));
                }
            }
            Ok(YamlValue::Seq(items))
        }
    }

    /// Whether a scalar token opens a quote it doesn't close.
    fn is_unterminated_quoted(s: &str) -> bool {
        let s = s.trim();
        if let Some(inner) = s.strip_prefix('\'') {
            return !inner.contains('\'');
        }
        if let Some(inner) = s.strip_prefix('"') {
            return !inner.contains('"');
        }
        false
    }

    fn indent_of(line: &str) -> usize {
        line.len() - line.trim_start_matches(' ').len()
    }

    /// Split "key: value" respecting quoted keys.
    fn split_key(trimmed: &str) -> Option<(&str, &str)> {
        let bytes = trimmed.as_bytes();
        let mut in_single = false;
        let mut in_double = false;
        for (i, &b) in bytes.iter().enumerate() {
            match b {
                b'\'' if !in_double => in_single = !in_single,
                b'"' if !in_single => in_double = !in_double,
                b':' if !in_single && !in_double => {
                    // must be followed by space or end (else it's part of the
                    // value, like a URL's scheme — actually in YAML keys the
                    // first ": " wins; "x:y" has no space so 'x:y' is the KEY
                    // only when followed by EOL... PyYAML treats "x:y" as a
                    // plain scalar key of a complex form; for state files
                    // keys are simple. Follow ": " or ":<EOL>".
                    if i + 1 == bytes.len() {
                        return Some((&trimmed[..i], ""));
                    }
                    if bytes[i + 1] == b' ' {
                        return Some((&trimmed[..i], trimmed[i + 1..].trim()));
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Extract (key, tag) where key may be "!!set" itself or carry a tag.
    fn parse_key_and_tag(key: &str) -> (String, Option<String>) {
        let key = key.trim();
        if let Some(stripped) = key.strip_prefix("!!") {
            // tag on the key position: "!!set" as a value indicator
            return (stripped.to_string(), Some(stripped.to_string()));
        }
        (key.to_string(), None)
    }

    /// Strip a leading `!!tag` from a value token ("!!set {}" -> ("{}",
    /// Some("set"))).
    fn strip_value_tag(rest: &str) -> (&str, Option<String>) {
        if let Some(after) = rest.strip_prefix("!!") {
            let (tag, remainder) = after.split_once(' ').unwrap_or((after, ""));
            return (remainder.trim(), Some(tag.to_string()));
        }
        (rest, None)
    }

    fn parse_scalar_key(s: &str) -> String {
        match parse_scalar(s) {
            YamlValue::Str(s) => s,
            YamlValue::Int(i) => i.to_string(),
            YamlValue::Float(f) => f.to_string(),
            YamlValue::Bool(b) => b.to_string(),
            YamlValue::Null => String::new(),
            _ => s.to_string(),
        }
    }

    fn parse_scalar_with_tag(s: &str, tag: &Option<String>) -> YamlValue {
        if let Some(tag) = tag
            && tag == "set"
        {
            return YamlValue::Set(vec![]);
        }
        parse_scalar(s)
    }

    /// Parse a scalar token (unquoted, single-quoted, or double-quoted),
    /// applying YAML 1.1 implicit resolution like PyYAML's safe_load.
    fn parse_scalar(s: &str) -> YamlValue {
        let s = s.trim();
        if s.is_empty() {
            return YamlValue::Null;
        }
        // inline flow collections
        if s == "{}" {
            return YamlValue::Map(vec![]);
        }
        if s == "[]" {
            return YamlValue::Seq(vec![]);
        }
        // quoted forms
        if let Some(stripped) = s.strip_prefix('\'') {
            let inner = stripped.strip_suffix('\'').unwrap_or(stripped);
            return YamlValue::Str(inner.replace("''", "'"));
        }
        if let Some(stripped) = s.strip_prefix('"') {
            let inner = stripped.strip_suffix('"').unwrap_or(stripped);
            return YamlValue::Str(unescape_double(inner));
        }
        // null forms
        if matches!(s, "~" | "null" | "Null" | "NULL") {
            return YamlValue::Null;
        }
        // bool forms (PyYAML 1.1: yes/no/on/off ARE bools on load)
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
            return YamlValue::Bool(matches!(
                s,
                "yes" | "Yes" | "YES" | "true" | "True" | "TRUE" | "on" | "On" | "ON"
            ));
        }
        // int
        if let Some(v) = parse_int(s) {
            return YamlValue::Int(v);
        }
        // float
        if let Some(v) = parse_float(s) {
            return YamlValue::Float(v);
        }
        YamlValue::Str(s.to_string())
    }

    fn parse_int(s: &str) -> Option<i64> {
        let body = s.strip_prefix(['+', '-']).unwrap_or(s);
        if let Some(rest) = body.strip_prefix("0b") {
            return i64::from_str_radix(&rest.replace('_', ""), 2).ok();
        }
        if let Some(rest) = body.strip_prefix("0x") {
            return i64::from_str_radix(&rest.replace('_', ""), 16).ok();
        }
        if body.len() > 1
            && body.starts_with('0')
            && body.chars().all(|c| c.is_ascii_digit() || c == '_')
        {
            return i64::from_str_radix(&body[1..].replace('_', ""), 8).ok();
        }
        if body.chars().all(|c| c.is_ascii_digit() || c == '_') && !body.is_empty() {
            return body.replace('_', "").parse().ok();
        }
        None
    }

    fn parse_float(s: &str) -> Option<f64> {
        let body = s.strip_prefix(['+', '-']).unwrap_or(s);
        if body == ".inf" || body == ".Inf" || body == ".INF" {
            return Some(f64::INFINITY);
        }
        if body == ".nan" || body == ".NaN" || body == ".NAN" {
            return Some(f64::NAN);
        }
        let cleaned = s.replace('_', "");
        if cleaned.contains('.')
            && cleaned
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | 'e' | 'E'))
        {
            return cleaned.parse().ok();
        }
        None
    }

    fn unescape_double(s: &str) -> String {
        let mut out = String::new();
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('0') => out.push('\0'),
                Some('a') => out.push('\u{7}'),
                Some('b') => out.push('\u{8}'),
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('v') => out.push('\u{b}'),
                Some('f') => out.push('\u{c}'),
                Some('r') => out.push('\r'),
                Some('e') => out.push('\u{1b}'),
                Some(' ') => out.push(' '),
                Some('"') => out.push('"'),
                Some('/') => out.push('/'),
                Some('\\') => out.push('\\'),
                Some('N') => out.push('\u{85}'),
                Some('_') => out.push('\u{a0}'),
                Some('L') => out.push('\u{2028}'),
                Some('P') => out.push('\u{2029}'),
                Some('x') => {
                    let hex: String = chars.by_ref().take(2).collect();
                    if let Ok(v) = u8::from_str_radix(&hex, 16) {
                        out.push(v as char);
                    }
                }
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if let Ok(v) = u32::from_str_radix(&hex, 16)
                        && let Some(ch) = char::from_u32(v)
                    {
                        out.push(ch);
                    }
                }
                Some('U') => {
                    let hex: String = chars.by_ref().take(8).collect();
                    if let Ok(v) = u32::from_str_radix(&hex, 16)
                        && let Some(ch) = char::from_u32(v)
                    {
                        out.push(ch);
                    }
                }
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        }
        out
    }
}

use yaml_value::YamlValue;

fn state_field<'a>(data: &'a YamlValue, field_name: &str) -> Option<&'a YamlValue> {
    data.get(field_name)
        .or_else(|| data.get(&field_name.replace('_', "-")))
}

fn migration_state_from_data(data: &YamlValue) -> Result<MigrationState, String> {
    let partition = get_string_field(data, "partition");
    let files = get_path_set(data, "files");
    let directories = get_path_set(data, "directories");

    let mut partitions_contents: Vec<(String, MigrationContents)> = Vec::new();
    if let Some(YamlValue::Map(entries)) = state_field(data, "partitions_contents") {
        for (name, contents) in entries {
            partitions_contents.push((
                name.clone(),
                MigrationContents {
                    files: contents
                        .get("files")
                        .and_then(|v| v.as_string_collection())
                        .unwrap_or_default(),
                    directories: contents
                        .get("directories")
                        .and_then(|v| v.as_string_collection())
                        .unwrap_or_default(),
                },
            ));
        }
    }

    // part_properties: keep as generic map (hyphen or underscore keys both
    // preserved as-is; pydantic's extra="ignore" + by-name population
    // accepts either).
    let mut part_properties: Vec<(String, Value)> = Vec::new();
    if let Some(YamlValue::Map(entries)) = state_field(data, "part_properties") {
        for (key, value) in entries {
            part_properties.push((key.clone(), yaml_to_value(value)));
        }
    }

    let project_options = match state_field(data, "project_options") {
        None | Some(YamlValue::Null) => ProjectOptions::default(),
        Some(v) => project_options_from_yaml(v)?,
    };

    Ok(MigrationState {
        partition,
        files,
        directories,
        partitions_contents,
        part_properties,
        project_options,
    })
}

fn project_options_from_yaml(data: &YamlValue) -> Result<ProjectOptions, String> {
    let as_json = yaml_to_json(data);
    ProjectOptions::from_marshaled(&as_json).ok_or_else(|| "invalid project_options".to_string())
}

fn yaml_to_value(value: &YamlValue) -> Value {
    match value {
        YamlValue::Null => Value::Null,
        YamlValue::Bool(b) => Value::Bool(*b),
        YamlValue::Int(i) => Value::Int(*i),
        YamlValue::Float(f) => Value::Float(*f),
        YamlValue::Str(s) => Value::Str(s.clone()),
        YamlValue::Seq(items) => Value::Seq(items.iter().map(yaml_to_value).collect()),
        YamlValue::Map(entries) => Value::Map(
            entries
                .iter()
                .map(|(k, v)| (k.clone(), yaml_to_value(v)))
                .collect(),
        ),
        YamlValue::Set(items) => Value::Set(items.clone()),
    }
}

pub fn yaml_to_json(value: &YamlValue) -> serde_json::Value {
    match value {
        YamlValue::Null => serde_json::Value::Null,
        YamlValue::Bool(b) => serde_json::Value::Bool(*b),
        YamlValue::Int(i) => serde_json::Value::Number((*i).into()),
        YamlValue::Float(f) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        YamlValue::Str(s) => serde_json::Value::String(s.clone()),
        YamlValue::Seq(items) => serde_json::Value::Array(items.iter().map(yaml_to_json).collect()),
        YamlValue::Map(entries) => {
            let mut map = serde_json::Map::new();
            for (k, v) in entries {
                map.insert(k.clone(), yaml_to_json(v));
            }
            serde_json::Value::Object(map)
        }
        YamlValue::Set(items) => serde_json::Value::Array(
            items
                .iter()
                .map(|s| serde_json::Value::String(s.clone()))
                .collect(),
        ),
    }
}

fn get_string_field(data: &YamlValue, key: &str) -> Option<String> {
    match state_field(data, key) {
        None | Some(YamlValue::Null) => None,
        Some(YamlValue::Str(s)) => Some(s.clone()),
        Some(other) => Some(format!("{other:?}")),
    }
}

fn get_string_list(data: &YamlValue, key: &str) -> Option<Vec<String>> {
    match state_field(data, key) {
        None | Some(YamlValue::Null) => None,
        Some(v) => v.as_string_collection(),
    }
}

fn get_path_set(data: &YamlValue, key: &str) -> Vec<String> {
    match state_field(data, key) {
        None | Some(YamlValue::Null) => vec![],
        Some(v) => v.as_string_collection().unwrap_or_default(),
    }
}

fn get_string_set(data: &YamlValue, key: &str) -> Vec<String> {
    get_path_set(data, key)
}

fn get_json_map(data: &YamlValue, key: &str) -> serde_json::Map<String, serde_json::Value> {
    match state_field(data, key) {
        Some(YamlValue::Map(_)) | Some(YamlValue::Set(_)) => {
            match yaml_to_json(state_field(data, key).expect("checked")) {
                serde_json::Value::Object(map) => map,
                _ => serde_json::Map::new(),
            }
        }
        _ => serde_json::Map::new(),
    }
}

/// Decode a hex string into bytes; empty on failure.
pub fn hex_to_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect()
}

/// Construct a synthetic state for a step (planner's _run_step),
/// with part properties and project options.
pub fn synthetic_for(
    step: Step,
    properties: Vec<(String, crate::yaml_emitter::Value)>,
    options: &crate::project_vars::ProjectOptions,
) -> StepStateData {
    synthetic_for_with_overlay_hash(step, properties, options, None)
}

/// Like `synthetic_for`, but records the live overlay chain hash on
/// Build/Stage states (Python `_run_step` writes
/// `overlay_hash=self._layer_state.get_overlay_hash().hex()`).
#[allow(clippy::too_many_arguments)]
pub fn synthetic_for_with_overlay_hash(
    step: Step,
    properties: Vec<(String, crate::yaml_emitter::Value)>,
    options: &crate::project_vars::ProjectOptions,
    overlay_hash: Option<String>,
) -> StepStateData {
    let base = crate::states::MigrationState {
        part_properties: properties,
        project_options: options.clone(),
        ..Default::default()
    };
    match step {
        Step::Pull => StepStateData::Pull(PullState {
            base,
            assets: Default::default(),
            outdated_dirs: None,
            outdated_files: None,
        }),
        Step::Overlay => StepStateData::Overlay(OverlayState { base }),
        Step::Build => StepStateData::Build(BuildState {
            base,
            assets: Default::default(),
            overlay_hash: overlay_hash.clone(),
        }),
        Step::Stage => StepStateData::Stage(StageState {
            base,
            backstage_files: vec![],
            backstage_directories: vec![],
            overlay_hash: overlay_hash.clone(),
        }),
        Step::Prime => StepStateData::Prime(PrimeState {
            base,
            dependency_paths: vec![],
            primed_stage_packages: vec![],
        }),
    }
}

/// Construct a synthetic PULL state carrying outdated files/dirs.
pub fn synthetic_pull(
    properties: Vec<(String, crate::yaml_emitter::Value)>,
    options: &crate::project_vars::ProjectOptions,
    outdated_files: Option<Vec<String>>,
    outdated_dirs: Option<Vec<String>>,
) -> StepStateData {
    StepStateData::Pull(PullState {
        base: crate::states::MigrationState {
            part_properties: properties,
            project_options: options.clone(),
            ..Default::default()
        },
        assets: Default::default(),
        outdated_dirs,
        outdated_files,
    })
}

/// Build a hex-string validator mirror (`validate_hex_string`): values must
/// parse as hex or be empty. Returns Err for invalid values.
pub fn validate_hex_string(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    }
    if !value.len().is_multiple_of(2) {
        return Err(format!("non-hexadecimal string found in {value:?}"));
    }
    for pair in value.as_bytes().chunks(2) {
        if std::str::from_utf8(pair)
            .ok()
            .and_then(|s| u8::from_str_radix(s, 16).ok())
            .is_none()
        {
            return Err(format!("non-hexadecimal string found in {value:?}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_options() -> ProjectOptions {
        ProjectOptions {
            application_name: "test".to_string(),
            arch_triplet: "x86_64-linux-gnu".to_string(),
            target_arch: "amd64".to_string(),
            project_vars_part_name: None,
            project_vars: crate::project_vars::ProjectVarInfo::new(),
        }
    }

    #[test]
    fn empty_pull_state_yaml_matches_python() {
        let state = StepStateData::Pull(PullState {
            base: MigrationState {
                project_options: base_options(),
                ..Default::default()
            },
            assets: serde_json::Map::new(),
            outdated_dirs: None,
            outdated_files: None,
        });
        let yaml = state.to_yaml();
        // Byte-equality with the committed golden fixture (the empty
        // pull state is exactly what pull-state-empty.yaml contains).
        let golden = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/unit/fixtures/golden/state/pull-state-empty.yaml"),
        )
        .expect("golden fixture");
        assert_eq!(yaml, golden);
    }

    #[test]
    fn load_pull_state_with_outdated() {
        let text = "assets: {}\ndirectories: !!set {}\nfiles: !!set {}\noutdated_dirs:\n- src/old\noutdated_files:\n- src/a.c\npart_properties:\n  plugin: nil\npartition: null\npartitions_contents: {}\nproject_options:\n  application_name: test\n  arch_triplet: ''\n  project_vars: {}\n  project_vars_part_name: null\n  target_arch: amd64\n";
        let parsed = yaml_value::parse_yaml(text).expect("parses");
        let state = StepStateData::from_yaml_data(Step::Pull, &parsed).expect("valid state");
        if let StepStateData::Pull(pull) = &state {
            assert_eq!(pull.outdated_files, Some(vec!["src/a.c".to_string()]));
            assert_eq!(pull.outdated_dirs, Some(vec!["src/old".to_string()]));
        } else {
            panic!("wrong state kind");
        }
    }

    #[test]
    fn hex_validation() {
        assert!(validate_hex_string("deadbeef").is_ok());
        assert!(validate_hex_string("").is_ok());
        assert!(validate_hex_string("xyz").is_err());
    }

    #[test]
    fn parse_scalars() {
        use yaml_value::parse_yaml;
        // quoted yes-likes stay strings on load
        let v = parse_yaml("k: 'yes'").unwrap();
        assert_eq!(v.get("k"), Some(&YamlValue::Str("yes".to_string())));
        // unquoted yes becomes bool (YAML 1.1)
        let v = parse_yaml("k: yes").unwrap();
        assert_eq!(v.get("k"), Some(&YamlValue::Bool(true)));
        // empty set
        let v = parse_yaml("files: !!set {}\n").unwrap();
        assert_eq!(v.get("files"), Some(&YamlValue::Set(vec![])));
        // plain 0755 with quotes stays string
        let v = parse_yaml("mode: '0755'").unwrap();
        assert_eq!(v.get("mode"), Some(&YamlValue::Str("0755".to_string())));
    }

    #[test]
    fn parse_nested_seq_of_maps() {
        use yaml_value::parse_yaml;
        let v = parse_yaml("build-environment:\n- ENV1: 'on'\n- ENV2: 'off'\n").unwrap();
        match v.get("build-environment") {
            Some(YamlValue::Seq(items)) => {
                assert_eq!(items.len(), 2);
                assert_eq!(
                    items[0].get("ENV1"),
                    Some(&YamlValue::Str("on".to_string()))
                );
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
}
