//! Bedrock **rawtext** (Raw Message JSON) decoder and resolver (`IMPL-028`).
//!
//! Rawtext is the JSON text format the Bedrock client renders in chat
//! (`/tellraw`), titles (`/titleraw`), books, signs, item names and the
//! `Text` packet (`0x09`) JSON message types. Format facts verified against
//! pinned sources:
//!
//! - **Document shape** — the root is a single object `{"rawtext": [node,
//!   ...]}`; each node is an object carrying exactly **one content tag**:
//!   `text`, `translate` (optionally with `with`), `selector`, or `score`.
//!   `[VERIFIED]` Microsoft Learn "Raw Message JSON" (official Bedrock
//!   creator reference, `view=minecraft-bedrock-stable`) + `minecraft.wiki`
//!   "Raw JSON text format" ("must contain one *content* tag: text,
//!   translate, score, or selector").
//! - **`with` accepts both shapes** — an array of plain strings
//!   (`"with": ["value1", "value2"]`) *or* an object containing a nested
//!   `rawtext` list (`"with": {"rawtext": [{"text": "value1"}]}`), and the
//!   nested form may contain any component including `translate` and
//!   `score`. `[VERIFIED]` Microsoft Learn Raw Message JSON (both examples
//!   shown verbatim) + `wiki.bedrock.dev/text/rawtext` (nested
//!   `{"translate":"Hello %%s and %%s","with":{"rawtext":[...]}}` example).
//! - **Slots** — placeholders inside translated templates are `%%1`, `%%2`
//!   (indexed, orderable via `"%%2 ... %%1"`) and `%%s` (sequential); lang
//!   templates use the `%s` / `%1` / `%1$s` family. "If no argument is
//!   provided for a slot, the slot is not displayed" (omitted, not printed
//!   literally). `%%` before anything else escapes to a literal `%`.
//!   `[VERIFIED]` Microsoft Learn Raw Message JSON + `wiki.bedrock.dev`
//!   (ordering + `%%s` examples) + `minecraft.wiki`.
//! - **Missing translation key** — "the identifier itself is used as the
//!   translation text" and placeholders in it are still filled.
//!   `[STRONG]` `minecraft.wiki` + `wiki.bedrock.dev` ("the literal string
//!   is output with placeholders filled").
//! - **`score`** — object with required `name` (player name, selector, or
//!   `*` meaning the reader's own score) and `objective`; **`selector`** —
//!   string, displays the selected entity name(s). `[VERIFIED]` Microsoft
//!   Learn + `wiki.bedrock.dev`.
//! - **Wire context** — `Text` packet (`0x09`) message types `JSON = 10`,
//!   `JSON_WHISPER = 9`, `JSON_ANNOUNCEMENT = 11` carry rawtext JSON in
//!   `message`; the `TRANSLATION`/`POPUP`/`JUKEBOX_POPUP` types instead
//!   carry a key + `parameters` list with `needsTranslation = true`.
//!   `[VERIFIED]` `pmmp/BedrockProtocol@35.0.3+bedrock-1.21.50`
//!   `src/TextPacket.php`.
//!
//! **Deliberately unsupported (documented gaps, not guesses):** the
//! `scoreboard` content tag is *named* by Microsoft Learn ("Other content
//! tags include translate, with, score, and scoreboard") but never
//! documented there or anywhere else found; it is rejected with
//! [`RawTextError::UnknownContentTag`] until a shape is verified. Java-only
//! components (`keybind`, `nbt`, `extra`, formatting tags) are rejected the
//! same way.

use crate::LangTable;

/// Maximum accepted rawtext payload size (bytes).
pub const MAX_RAWTEXT_BYTES: usize = 64 * 1024;

/// Maximum number of rawtext nodes (including nested `with` arguments).
pub const MAX_RAWTEXT_NODES: usize = 256;

/// Maximum `with` nesting depth.
pub const MAX_RAWTEXT_DEPTH: usize = 8;

/// Maximum structural nesting depth accepted by the JSON reader.
pub const MAX_JSON_DEPTH: usize = 32;

/// One rawtext component, exactly as it appears in the `rawtext` array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawTextNode {
    /// `{"text": "..."}` — literal text, may contain `§` formatting codes.
    Text(String),
    /// `{"translate": "key", "with": ...}` — localization lookup; `with`
    /// holds the substitution arguments (each nested node).
    Translate {
        /// Localization key.
        key: String,
        /// Substitution arguments (empty when `with` is absent).
        with: Vec<RawTextNode>,
    },
    /// `{"selector": "@..."}` — entity selector, resolves to name(s).
    Selector(String),
    /// `{"score": {"name": "...", "objective": "..."}}` — scoreboard value.
    Score {
        /// Player name, selector, or `*` (the reader's own score).
        name: String,
        /// Scoreboard objective name.
        objective: String,
    },
}

/// A rawtext node after translation resolution.
///
/// `Selector`/`Score` nodes (and any `translate` whose `with` arguments
/// contain such nodes) need world/scoreboard state the text layer does not
/// have, so when the supplied [`DynamicTextResolver`] cannot resolve them
/// the *original node* is preserved in [`ResolvedText::Unresolved`] — the
/// caller can retry later with a resolver that has the data. Nothing is
/// silently dropped or invented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedText {
    /// Fully resolved text (may contain `§` formatting codes).
    Literal(String),
    /// A node that could not be fully resolved; contains the original
    /// [`RawTextNode`] for a later retry.
    Unresolved(RawTextNode),
}

impl ResolvedText {
    /// The resolved literal, or `None` for unresolved nodes.
    #[must_use]
    pub fn as_literal(&self) -> Option<&str> {
        match self {
            Self::Literal(text) => Some(text),
            Self::Unresolved(_) => None,
        }
    }
}

/// World-state lookups the text layer needs for `selector` and `score`
/// nodes. The Bedrock client resolves these against the local world and
/// scoreboard; bol-text has neither, so they are injected here.
pub trait DynamicTextResolver {
    /// The display name of the entity/entities matched by `selector`
    /// (e.g. `"@s"`), or `None` when unknown.
    fn selector_name(&self, selector: &str) -> Option<String>;
    /// The scoreboard value of `name` (player, selector, or `*` for the
    /// reader) under `objective`, or `None` when unknown.
    fn score_value(&self, name: &str, objective: &str) -> Option<String>;
}

/// A [`DynamicTextResolver`] with no world access: every dynamic node stays
/// [`ResolvedText::Unresolved`].
#[derive(Debug, Clone, Copy, Default)]
pub struct NoDynamicResolution;

impl DynamicTextResolver for NoDynamicResolution {
    fn selector_name(&self, _selector: &str) -> Option<String> {
        None
    }

    fn score_value(&self, _name: &str, _objective: &str) -> Option<String> {
        None
    }
}

/// Errors from decoding a rawtext payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawTextError {
    /// Payload exceeds [`MAX_RAWTEXT_BYTES`].
    InputTooLarge,
    /// JSON syntax error at byte `offset`.
    JsonSyntax {
        /// What was wrong.
        message: String,
        /// Byte offset where the problem was found.
        offset: usize,
    },
    /// The JSON root is not an object.
    RootNotObject,
    /// The root object has no `"rawtext"` key.
    MissingRawtextKey,
    /// The `"rawtext"` value is not an array.
    RawtextNotArray,
    /// A `rawtext` element is not an object.
    NodeNotObject,
    /// A node object has no content tag (e.g. only `"with"`).
    NoContentTag,
    /// A node object carries more than one content tag.
    MultipleContentTags,
    /// A node object key is not a documented rawtext tag.
    UnknownContentTag {
        /// The offending key.
        tag: String,
    },
    /// A content tag's value is not a string.
    ContentValueNotString {
        /// The offending tag (`text`, `translate`, or `selector`).
        tag: &'static str,
    },
    /// A `"with"` value is neither a string array nor a rawtext object.
    WithWrongShape,
    /// A `"with"` array element is not a string.
    WithArrayElementNotString,
    /// A `"score"` value is not an object.
    ScoreNotObject,
    /// A `"score"` object is missing `name` or `objective`.
    ScoreMissingField {
        /// The missing field.
        field: &'static str,
    },
    /// A `"score"` field is not a string.
    ScoreFieldNotString {
        /// The offending field.
        field: &'static str,
    },
    /// More than [`MAX_RAWTEXT_NODES`] nodes in one payload.
    TooManyNodes,
    /// `with` nesting deeper than [`MAX_RAWTEXT_DEPTH`].
    DepthExceeded,
}

impl std::fmt::Display for RawTextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InputTooLarge => {
                write!(f, "rawtext payload exceeds {MAX_RAWTEXT_BYTES} bytes")
            }
            Self::JsonSyntax { message, offset } => {
                write!(f, "rawtext JSON syntax error at byte {offset}: {message}")
            }
            Self::RootNotObject => write!(f, "rawtext root must be an object"),
            Self::MissingRawtextKey => write!(f, "rawtext root object has no \"rawtext\" key"),
            Self::RawtextNotArray => write!(f, "\"rawtext\" value must be an array"),
            Self::NodeNotObject => write!(f, "rawtext node must be an object"),
            Self::NoContentTag => {
                write!(
                    f,
                    "rawtext node has no content tag (text/translate/selector/score)"
                )
            }
            Self::MultipleContentTags => {
                write!(f, "rawtext node carries more than one content tag")
            }
            Self::UnknownContentTag { tag } => write!(
                f,
                "unknown rawtext tag \"{tag}\" (documented tags: text, translate, with, \
                 selector, score; the \"scoreboard\" tag mentioned by Microsoft Learn has no \
                 published shape and is rejected until verified)"
            ),
            Self::ContentValueNotString { tag } => {
                write!(f, "\"{tag}\" content tag value must be a string")
            }
            Self::WithWrongShape => write!(
                f,
                "\"with\" must be an array of strings or an object with a \"rawtext\" array"
            ),
            Self::WithArrayElementNotString => {
                write!(f, "\"with\" array elements must be strings")
            }
            Self::ScoreNotObject => write!(f, "\"score\" value must be an object"),
            Self::ScoreMissingField { field } => {
                write!(f, "\"score\" object is missing the \"{field}\" field")
            }
            Self::ScoreFieldNotString { field } => {
                write!(f, "\"score\" field \"{field}\" must be a string")
            }
            Self::TooManyNodes => {
                write!(f, "rawtext payload exceeds {MAX_RAWTEXT_NODES} nodes")
            }
            Self::DepthExceeded => {
                write!(
                    f,
                    "rawtext \"with\" nesting exceeds {MAX_RAWTEXT_DEPTH} levels"
                )
            }
        }
    }
}

impl std::error::Error for RawTextError {}

// ---------------------------------------------------------------------------
// Bounded JSON reader (private): the exact subset rawtext needs, with
// structural depth and input-size caps, in the crate's house style of
// hand-rolled bounded parsers (like bol-assets' PNG/ZIP readers).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    fn get<'a>(&'a self, key: &str) -> Option<&'a JsonValue> {
        // Last occurrence wins, matching common JSON reader behavior.
        match self {
            Self::Object(fields) => fields.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

struct JsonReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonReader<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn err<T>(&self, message: &str) -> Result<T, RawTextError> {
        Err(RawTextError::JsonSyntax {
            message: message.to_owned(),
            offset: self.pos,
        })
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_document(mut self) -> Result<JsonValue, RawTextError> {
        self.skip_ws();
        let value = self.parse_value(0)?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return self.err("trailing bytes after JSON document");
        }
        Ok(value)
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, RawTextError> {
        if depth > MAX_JSON_DEPTH {
            return self.err("JSON nesting too deep");
        }
        match self.peek() {
            Some(b'{') => self.parse_object(depth),
            Some(b'[') => self.parse_array(depth),
            Some(b'"') => Ok(JsonValue::String(self.parse_string()?)),
            Some(b't') => self.parse_literal("true", JsonValue::Bool(true)),
            Some(b'f') => self.parse_literal("false", JsonValue::Bool(false)),
            Some(b'n') => self.parse_literal("null", JsonValue::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            Some(_) => self.err("unexpected character"),
            None => self.err("unexpected end of input"),
        }
    }

    fn parse_literal(&mut self, word: &str, value: JsonValue) -> Result<JsonValue, RawTextError> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            self.err("invalid literal")
        }
    }

    fn parse_number(&mut self) -> Result<JsonValue, RawTextError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return self.err("invalid number"),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return self.err("invalid number fraction");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return self.err("invalid number exponent");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        // Rawtext never uses numbers; keep the validated token verbatim.
        let token = self.bytes[start..self.pos]
            .iter()
            .map(|&b| char::from(b))
            .collect();
        Ok(JsonValue::Number(token))
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, RawTextError> {
        self.pos += 1; // '{'
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(fields));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return self.err("expected object key string");
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return self.err("expected ':' after object key");
            }
            self.pos += 1;
            self.skip_ws();
            let value = self.parse_value(depth + 1)?;
            fields.push((key, value));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(fields));
                }
                _ => return self.err("expected ',' or '}' in object"),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, RawTextError> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            self.skip_ws();
            let value = self.parse_value(depth + 1)?;
            items.push(value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return self.err("expected ',' or ']' in array"),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, RawTextError> {
        self.pos += 1; // '"'
        let mut out = String::new();
        loop {
            let Some(&b) = self.bytes.get(self.pos) else {
                return self.err("unterminated string");
            };
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let Some(&escape) = self.bytes.get(self.pos) else {
                        return self.err("unterminated escape");
                    };
                    self.pos += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.parse_hex4()?;
                            let ch = if (0xD800..=0xDBFF).contains(&first) {
                                // Leading surrogate: must pair with a
                                // trailing \uXXXX escape.
                                if self.bytes.get(self.pos) != Some(&b'\\')
                                    || self.bytes.get(self.pos + 1) != Some(&b'u')
                                {
                                    return self.err("lone leading surrogate");
                                }
                                self.pos += 2;
                                let second = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&second) {
                                    return self.err("invalid surrogate pair");
                                }
                                let combined = 0x1_0000
                                    + ((u32::from(first) - 0xD800) << 10)
                                    + (u32::from(second) - 0xDC00);
                                char::from_u32(combined).ok_or_else(|| {
                                    RawTextError::JsonSyntax {
                                        message: "invalid surrogate pair".to_owned(),
                                        offset: self.pos,
                                    }
                                })?
                            } else if (0xDC00..=0xDFFF).contains(&first) {
                                return self.err("lone trailing surrogate");
                            } else {
                                char::from_u32(u32::from(first)).ok_or_else(|| {
                                    RawTextError::JsonSyntax {
                                        message: "invalid \\u escape".to_owned(),
                                        offset: self.pos,
                                    }
                                })?
                            };
                            out.push(ch);
                        }
                        _ => return self.err("invalid string escape"),
                    }
                }
                0x00..=0x1F => return self.err("unescaped control character in string"),
                _ => {
                    // Copy the raw UTF-8 byte(s). The input is a &str, and
                    // ASCII delimiters never split a multibyte sequence, so
                    // byte-wise copying stays valid UTF-8.
                    let start = self.pos;
                    while let Some(&b) = self.bytes.get(self.pos) {
                        if matches!(b, b'"' | b'\\' | 0x00..=0x1F) {
                            break;
                        }
                        self.pos += 1;
                    }
                    // SAFETY-free: validate via from_utf8 and map errors.
                    match std::str::from_utf8(&self.bytes[start..self.pos]) {
                        Ok(s) => out.push_str(s),
                        Err(_) => return self.err("invalid UTF-8 in string"),
                    }
                }
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, RawTextError> {
        let mut value = 0u16;
        for _ in 0..4 {
            let Some(&b) = self.bytes.get(self.pos) else {
                return self.err("truncated \\u escape");
            };
            let digit = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a') + 10,
                b'A'..=b'F' => u16::from(b - b'A') + 10,
                _ => return self.err("invalid \\u escape"),
            };
            value = value * 16 + digit;
            self.pos += 1;
        }
        Ok(value)
    }
}

// ---------------------------------------------------------------------------
// Rawtext decoding
// ---------------------------------------------------------------------------

/// Parses a rawtext payload (`{"rawtext": [...]}`) into typed nodes.
///
/// Strict decode: the root must be an object with a `"rawtext"` array, every
/// node must carry exactly one documented content tag, `with` must be a
/// string array or a nested rawtext object, and `score` must carry both
/// `name` and `objective`. Input size, node count, and nesting depth are
/// capped (see [`MAX_RAWTEXT_BYTES`], [`MAX_RAWTEXT_NODES`],
/// [`MAX_RAWTEXT_DEPTH`]).
///
/// # Errors
///
/// Returns [`RawTextError`] for oversized input, JSON syntax errors, or any
/// structural violation of the documented format.
pub fn parse_rawtext(payload: &str) -> Result<Vec<RawTextNode>, RawTextError> {
    if payload.len() > MAX_RAWTEXT_BYTES {
        return Err(RawTextError::InputTooLarge);
    }
    let value = JsonReader::new(payload).parse_document()?;
    let JsonValue::Object(fields) = value else {
        return Err(RawTextError::RootNotObject);
    };
    let root = JsonValue::Object(fields);
    let Some(JsonValue::Array(elements)) = root.get("rawtext") else {
        return Err(match root.get("rawtext") {
            Some(_) => RawTextError::RawtextNotArray,
            None => RawTextError::MissingRawtextKey,
        });
    };
    let mut node_count = 0usize;
    let mut nodes = Vec::with_capacity(elements.len().min(MAX_RAWTEXT_NODES));
    for element in elements {
        nodes.push(parse_node(element, 0, &mut node_count)?);
    }
    Ok(nodes)
}

/// Parses one `rawtext` node object.
fn parse_node(
    value: &JsonValue,
    depth: usize,
    node_count: &mut usize,
) -> Result<RawTextNode, RawTextError> {
    if depth >= MAX_RAWTEXT_DEPTH {
        return Err(RawTextError::DepthExceeded);
    }
    *node_count += 1;
    if *node_count > MAX_RAWTEXT_NODES {
        return Err(RawTextError::TooManyNodes);
    }
    let JsonValue::Object(fields) = value else {
        return Err(RawTextError::NodeNotObject);
    };

    // Every key must be a documented tag: one of the four content tags or
    // the "with" modifier. Unknown keys (including Java-only components and
    // the undocumented "scoreboard" tag) are named errors.
    const CONTENT_TAGS: [&str; 4] = ["text", "translate", "selector", "score"];
    for (key, _) in fields {
        if !CONTENT_TAGS.contains(&key.as_str()) && key != "with" {
            return Err(RawTextError::UnknownContentTag { tag: key.clone() });
        }
    }
    let content: Vec<&(String, JsonValue)> = fields
        .iter()
        .filter(|(key, _)| CONTENT_TAGS.contains(&key.as_str()))
        .collect();
    match content.len() {
        1 => {}
        0 => return Err(RawTextError::NoContentTag),
        _ => return Err(RawTextError::MultipleContentTags),
    }
    let (tag, value) = content[0];
    let node = match tag.as_str() {
        "text" => RawTextNode::Text(string_value(value, "text")?),
        "selector" => RawTextNode::Selector(string_value(value, "selector")?),
        "translate" => {
            let key = string_value(value, "translate")?;
            let with = match fields.iter().rev().find(|(k, _)| k == "with") {
                None => Vec::new(),
                Some((_, JsonValue::Array(items))) => {
                    let mut with = Vec::with_capacity(items.len());
                    for item in items {
                        // Documented array form: plain strings only.
                        match item {
                            JsonValue::String(s) => {
                                *node_count += 1;
                                if *node_count > MAX_RAWTEXT_NODES {
                                    return Err(RawTextError::TooManyNodes);
                                }
                                with.push(RawTextNode::Text(s.clone()));
                            }
                            _ => return Err(RawTextError::WithArrayElementNotString),
                        }
                    }
                    with
                }
                Some((_, JsonValue::Object(_))) => {
                    let Some(JsonValue::Array(items)) =
                        value_by_key(fields, "with").and_then(|v| v.get("rawtext"))
                    else {
                        return Err(RawTextError::WithWrongShape);
                    };
                    let mut with = Vec::with_capacity(items.len());
                    for item in items {
                        with.push(parse_node(item, depth + 1, node_count)?);
                    }
                    with
                }
                Some(_) => return Err(RawTextError::WithWrongShape),
            };
            RawTextNode::Translate { key, with }
        }
        "score" => {
            let JsonValue::Object(score_fields) = value else {
                return Err(RawTextError::ScoreNotObject);
            };
            let name = score_string(score_fields, "name")?;
            let objective = score_string(score_fields, "objective")?;
            RawTextNode::Score { name, objective }
        }
        _ => unreachable!("content tag filtered to the four documented tags"),
    };
    Ok(node)
}

fn value_by_key<'b>(fields: &'b [(String, JsonValue)], key: &str) -> Option<&'b JsonValue> {
    fields.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn string_value(value: &JsonValue, tag: &'static str) -> Result<String, RawTextError> {
    match value {
        JsonValue::String(s) => Ok(s.clone()),
        _ => Err(RawTextError::ContentValueNotString { tag }),
    }
}

fn score_string(
    fields: &[(String, JsonValue)],
    field: &'static str,
) -> Result<String, RawTextError> {
    match value_by_key(fields, field) {
        None => Err(RawTextError::ScoreMissingField { field }),
        Some(JsonValue::String(s)) => Ok(s.clone()),
        Some(_) => Err(RawTextError::ScoreFieldNotString { field }),
    }
}

// ---------------------------------------------------------------------------
// Resolution
// ---------------------------------------------------------------------------

/// Resolves parsed rawtext nodes against a localization table and a
/// dynamic-content resolver.
///
/// - `Text` copies through (§ codes intact, ready for
///   [`crate::parse_formatted_text`]).
/// - `Translate` substitutes its `with` arguments into the template:
///   from the lang table when the key exists (including `%other.key`
///   recursion, bounded as in [`LangTable::format`]), or the key itself
///   otherwise (documented Bedrock fallback), with slots `%%1`/`%%2`/`%%s`
///   and lang-style `%1`/`%1$s`/`%s` — a slot with no argument is omitted,
///   and `%%` escapes to a literal `%`.
/// - `Selector`/`Score` ask `dynamic`; when it returns `None` the node is
///   kept as [`ResolvedText::Unresolved`] (including a `translate` whose
///   arguments contain such a node), so nothing is dropped or invented.
///
/// The total resolved output is bounded by
/// [`crate::MAX_TRANSLATION_OUTPUT_BYTES`].
#[must_use]
pub fn resolve_rawtext(
    nodes: &[RawTextNode],
    lang: &LangTable,
    dynamic: &dyn DynamicTextResolver,
) -> Vec<ResolvedText> {
    let mut out = Vec::with_capacity(nodes.len());
    let mut budget = crate::MAX_TRANSLATION_OUTPUT_BYTES;
    for node in nodes {
        resolve_node(node, lang, dynamic, &mut out, &mut budget);
    }
    out
}

fn resolve_node(
    node: &RawTextNode,
    lang: &LangTable,
    dynamic: &dyn DynamicTextResolver,
    out: &mut Vec<ResolvedText>,
    budget: &mut usize,
) {
    match node {
        RawTextNode::Text(text) => {
            let mut literal = String::new();
            push_bounded(&mut literal, text, budget);
            out.push(ResolvedText::Literal(literal));
        }
        RawTextNode::Selector(selector) => match dynamic.selector_name(selector) {
            Some(name) => {
                let mut literal = String::new();
                push_bounded(&mut literal, &name, budget);
                out.push(ResolvedText::Literal(literal));
            }
            None => out.push(ResolvedText::Unresolved(node.clone())),
        },
        RawTextNode::Score { name, objective } => match dynamic.score_value(name, objective) {
            Some(value) => {
                let mut literal = String::new();
                push_bounded(&mut literal, &value, budget);
                out.push(ResolvedText::Literal(literal));
            }
            None => out.push(ResolvedText::Unresolved(node.clone())),
        },
        RawTextNode::Translate { key, with } => {
            // Resolve every argument first; if any stays dynamic the whole
            // translate is preserved unresolved for a later retry.
            let mut args = Vec::with_capacity(with.len());
            for arg in with {
                let mut arg_out = Vec::new();
                resolve_node(arg, lang, dynamic, &mut arg_out, budget);
                if arg_out.len() == 1
                    && let Some(text) = arg_out[0].as_literal()
                {
                    args.push(text.to_owned());
                } else {
                    out.push(ResolvedText::Unresolved(node.clone()));
                    return;
                }
            }
            let mut literal = String::new();
            if let Some(template) = lang.get_raw(key) {
                substitute(template, Some(lang), &args, &mut literal, budget, 0, &mut 0);
            } else {
                // Documented fallback: the identifier itself is the template.
                substitute(key, None, &args, &mut literal, budget, 0, &mut 0);
            }
            out.push(ResolvedText::Literal(literal));
        }
    }
}

/// Substitution scanner for translated templates.
///
/// Tokens (evidence: Microsoft Learn Raw Message JSON, `wiki.bedrock.dev`,
/// `minecraft.wiki`):
/// - `%%<n>` — indexed slot `n` (1-based); `%%s` — next sequential slot;
///   a slot with no available argument is omitted.
/// - `%%` before anything else — literal `%`.
/// - `<n>` alone or with `$s` (`%1`, `%1$s`) and `%s` — lang-style slots
///   (indexed / sequential), also omitted when no argument is available.
/// - `%<key>` — recursive lang-table lookup, but only when `lang` is
///   provided (i.e. the template came from the lang table); bounded by
///   [`crate::MAX_TRANSLATION_DEPTH`] and [`crate::MAX_TRANSLATION_STEPS`].
fn substitute(
    template: &str,
    lang: Option<&LangTable>,
    args: &[String],
    out: &mut String,
    budget: &mut usize,
    depth: usize,
    steps: &mut usize,
) {
    if depth >= crate::MAX_TRANSLATION_DEPTH || *steps >= crate::MAX_TRANSLATION_STEPS {
        push_bounded(out, template, budget);
        return;
    }
    *steps += 1;
    let mut chars = template.chars().peekable();
    let mut next_arg = 0usize;
    while let Some(ch) = chars.next() {
        if ch != '%' {
            let mut buf = [0u8; 4];
            push_bounded(out, ch.encode_utf8(&mut buf), budget);
            continue;
        }
        match chars.peek().copied() {
            // `%%N` indexed slot or `%%s` sequential slot; `%%` otherwise
            // escapes to a literal percent.
            Some('%') => {
                chars.next();
                match chars.peek().copied() {
                    Some(d) if d.is_ascii_digit() => {
                        let num = take_digits(&mut chars);
                        push_slot(out, args, None, &num, budget);
                    }
                    Some('s') => {
                        chars.next();
                        push_slot(out, args, Some(&mut next_arg), "s", budget);
                    }
                    _ => push_bounded(out, "%", budget),
                }
            }
            // Lang-style `%1`, `%1$s`, `%s`.
            Some(d) if d.is_ascii_digit() => {
                let num = take_digits(&mut chars);
                if chars.peek() == Some(&'$') {
                    let mut look = chars.clone();
                    look.next();
                    if look.peek() == Some(&'s') {
                        chars.next();
                        chars.next();
                    }
                }
                push_slot(out, args, None, &num, budget);
            }
            Some('s') => {
                chars.next();
                push_slot(out, args, Some(&mut next_arg), "s", budget);
            }
            // `%key` recursion, lang-table templates only.
            Some(c) if c.is_ascii_alphanumeric() || c == '_' => {
                let mut key = String::new();
                while let Some(&nc) = chars.peek() {
                    if nc.is_ascii_alphanumeric() || nc == '_' || nc == '.' {
                        key.push(nc);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if key == "s" {
                    push_slot(out, args, Some(&mut next_arg), "s", budget);
                } else if let Some(table) = lang
                    && let Some(referenced) = table.get_raw(&key)
                {
                    substitute(referenced, lang, args, out, budget, depth + 1, steps);
                } else {
                    push_bounded(out, "%", budget);
                    push_bounded(out, &key, budget);
                }
            }
            _ => push_bounded(out, "%", budget),
        }
    }
}

fn take_digits(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut num = String::new();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() {
            num.push(c);
            chars.next();
        } else {
            break;
        }
    }
    num
}

/// Writes one substitution slot: an indexed argument (`"1"`-based `num`) or
/// the next sequential argument. Slots without an argument are omitted
/// ("If no argument is provided for a slot, the slot is not displayed").
fn push_slot(
    out: &mut String,
    args: &[String],
    sequential: Option<&mut usize>,
    num: &str,
    budget: &mut usize,
) {
    let value = if let Some(idx) = sequential {
        let arg = args.get(*idx).cloned();
        *idx += 1;
        arg
    } else {
        num.parse::<usize>()
            .ok()
            .and_then(|n| args.get(n - 1).cloned())
    };
    if let Some(text) = value {
        push_bounded(out, &text, budget);
    }
}

/// Appends `s` to `out` without exceeding the remaining `budget` bytes,
/// cutting at a UTF-8 char boundary like `LangTable::push_bounded`.
fn push_bounded(out: &mut String, s: &str, budget: &mut usize) {
    if *budget == 0 {
        return;
    }
    let take = s.len().min(*budget);
    let mut end = take;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(&s[..end]);
    *budget -= end;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lang() -> LangTable {
        LangTable::parse(
            "chat.type.announcement=[%s] %s\n\
             item.apple.name=Apple\n\
             multiplayer.player.joined=%s joined the game\n\
             greeting=Hello %1$s and %2$s!\n\
             nested.root=Root %child.deep\n\
             child.deep=[deep]\n",
        )
    }

    // ---------------- JSON reader ----------------

    #[test]
    fn json_parses_scalars_and_containers() {
        let value = JsonReader::new(r#"{"a": [1, -2.5e3, true, false, null], "b": "x"}"#)
            .parse_document()
            .expect("valid json");
        let JsonValue::Object(fields) = &value else {
            panic!("root object");
        };
        assert_eq!(fields[0].0, "a");
        assert_eq!(value.get("b"), Some(&JsonValue::String("x".to_owned())));
    }

    #[test]
    fn json_string_escapes_and_surrogate_pairs() {
        let value = JsonReader::new(r#""a\n\t\"\\\/\u00A7 \uD83D\uDE00""#)
            .parse_document()
            .expect("valid escapes");
        assert_eq!(
            value,
            JsonValue::String("a\n\t\"\\/\u{00A7} \u{1F600}".to_owned())
        );
        assert!(JsonReader::new(r#""\uD83D""#).parse_document().is_err());
        assert!(JsonReader::new(r#""\uD800A""#).parse_document().is_err());
        assert!(JsonReader::new(r#""\q""#).parse_document().is_err());
        assert!(JsonReader::new("\"unterminated").parse_document().is_err());
    }

    #[test]
    fn json_rejects_malformed_documents() {
        for bad in [
            "{\"a\":}",       // missing value
            "[1,]",           // trailing comma
            "{\"a\" 1}",      // missing colon
            "{\"a\":1} junk", // trailing bytes
            "01",             // leading zero
            "1.",             // missing fraction digit
            "tru",            // truncated literal
            "",               // empty
        ] {
            assert!(
                JsonReader::new(bad).parse_document().is_err(),
                "should reject {bad:?}"
            );
        }
    }

    // ---------------- parse_rawtext ----------------

    #[test]
    fn parses_minimal_text_node() {
        let nodes = parse_rawtext(r#"{"rawtext":[{"text":"Hello World"}]}"#).expect("parse");
        assert_eq!(nodes, vec![RawTextNode::Text("Hello World".to_owned())]);
    }

    #[test]
    fn parses_all_content_tags_and_both_with_shapes() {
        let nodes = parse_rawtext(
            r#"{"rawtext":[
                {"text":"Hello §cWorld!"},
                {"selector":"@a[tag=wiki:winner]"},
                {"score":{"name":"*","objective":"wiki:money"}},
                {"translate":"chat.type.announcement","with":["value1","value2"]},
                {"translate":"nested","with":{"rawtext":[{"text":"a"},{"text":"b"}]}}
            ]}"#,
        )
        .expect("parse");
        assert_eq!(
            nodes,
            vec![
                RawTextNode::Text("Hello §cWorld!".to_owned()),
                RawTextNode::Selector("@a[tag=wiki:winner]".to_owned()),
                RawTextNode::Score {
                    name: "*".to_owned(),
                    objective: "wiki:money".to_owned()
                },
                RawTextNode::Translate {
                    key: "chat.type.announcement".to_owned(),
                    with: vec![
                        RawTextNode::Text("value1".to_owned()),
                        RawTextNode::Text("value2".to_owned()),
                    ]
                },
                RawTextNode::Translate {
                    key: "nested".to_owned(),
                    with: vec![
                        RawTextNode::Text("a".to_owned()),
                        RawTextNode::Text("b".to_owned()),
                    ]
                },
            ]
        );
    }

    #[test]
    fn rejects_structural_violations() {
        assert_eq!(
            parse_rawtext(r#"["text"]"#).unwrap_err(),
            RawTextError::RootNotObject
        );
        assert_eq!(
            parse_rawtext(r#"{"text":"x"}"#).unwrap_err(),
            RawTextError::MissingRawtextKey
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":{"text":"x"}}"#).unwrap_err(),
            RawTextError::RawtextNotArray
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":["x"]}"#).unwrap_err(),
            RawTextError::NodeNotObject
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":[{}]}"#).unwrap_err(),
            RawTextError::NoContentTag
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":[{"with":["x"]}]}"#).unwrap_err(),
            RawTextError::NoContentTag
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":[{"text":"a","selector":"@s"}]}"#).unwrap_err(),
            RawTextError::MultipleContentTags
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":[{"text":1}]}"#).unwrap_err(),
            RawTextError::ContentValueNotString { tag: "text" }
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":[{"keybind":"key.sneak"}]}"#).unwrap_err(),
            RawTextError::UnknownContentTag {
                tag: "keybind".to_owned()
            }
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":[{"scoreboard":{"name":"a"}}]}"#).unwrap_err(),
            RawTextError::UnknownContentTag {
                tag: "scoreboard".to_owned()
            }
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":[{"translate":"k","with":5}]}"#).unwrap_err(),
            RawTextError::WithWrongShape
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":[{"translate":"k","with":{"rawtext":"x"}}]}"#).unwrap_err(),
            RawTextError::WithWrongShape
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":[{"translate":"k","with":[{"text":"x"}]}]}"#).unwrap_err(),
            RawTextError::WithArrayElementNotString
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":[{"score":{"name":"a"}}]}"#).unwrap_err(),
            RawTextError::ScoreMissingField { field: "objective" }
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":[{"score":{"name":"a","objective":1}}]}"#).unwrap_err(),
            RawTextError::ScoreFieldNotString { field: "objective" }
        );
        assert_eq!(
            parse_rawtext(r#"{"rawtext":[{"score":"x"}]}"#).unwrap_err(),
            RawTextError::ScoreNotObject
        );
    }

    #[test]
    fn enforces_size_node_and_depth_caps() {
        assert_eq!(
            parse_rawtext(&format!(
                r#"{{"rawtext":[{{"text":"{}"}}]}}"#,
                "x".repeat(MAX_RAWTEXT_BYTES)
            ))
            .unwrap_err(),
            RawTextError::InputTooLarge
        );
        let many = format!(
            r#"{{"rawtext":[{}]}}"#,
            vec![r#"{"text":"a"}"#; MAX_RAWTEXT_NODES + 1].join(",")
        );
        assert_eq!(
            parse_rawtext(&many).unwrap_err(),
            RawTextError::TooManyNodes
        );
        // A chain of nested translates one level deeper than the cap: the
        // node parsed at depth == MAX_RAWTEXT_DEPTH must be rejected.
        let mut chain = r#"{"text":"a"}"#.to_owned();
        for _ in 0..=MAX_RAWTEXT_DEPTH {
            chain = format!(r#"{{"translate":"k","with":{{"rawtext":[{chain}]}}}}"#);
        }
        let doc = format!(r#"{{"rawtext":[{chain}]}}"#);
        assert_eq!(
            parse_rawtext(&doc).unwrap_err(),
            RawTextError::DepthExceeded
        );
    }

    // ---------------- resolve_rawtext ----------------

    fn literals(nodes: &[ResolvedText]) -> Vec<String> {
        nodes
            .iter()
            .map(|n| n.as_literal().unwrap_or_default().to_owned())
            .collect()
    }

    #[test]
    fn resolves_text_verbatim() {
        let nodes = parse_rawtext(r#"{"rawtext":[{"text":"Hello §cWorld!"}]}"#).expect("parse");
        let resolved = resolve_rawtext(&nodes, &LangTable::default(), &NoDynamicResolution);
        assert_eq!(literals(&resolved), ["Hello §cWorld!"]);
        // End-to-end with the §-code parser (BOL.08.01).
        let spans = crate::parse_formatted_text(resolved[0].as_literal().unwrap_or_default());
        assert_eq!(spans[1].style.color, Some(crate::Rgb(0xFF, 0x55, 0x55)));
    }

    #[test]
    fn resolves_translate_from_lang_table_with_args() {
        // Microsoft Learn example: chat.type.announcement=[%s] %s.
        let nodes = parse_rawtext(
            r#"{"rawtext":[{"translate":"chat.type.announcement","with":["value1","value2"]}]}"#,
        )
        .expect("parse");
        let resolved = resolve_rawtext(&nodes, &lang(), &NoDynamicResolution);
        assert_eq!(literals(&resolved), ["[value1] value2"]);
    }

    #[test]
    fn resolves_missing_key_as_template_with_rawtext_slots() {
        // wiki.bedrock.dev: "Hello %%s and %%s" + Steve/Apple.
        let nodes = parse_rawtext(
            r#"{"rawtext":[{"translate":"Hello %%s and %%s","with":{"rawtext":[{"text":"Steve"},{"translate":"item.apple.name"}]}}]}"#,
        )
        .expect("parse");
        let resolved = resolve_rawtext(&nodes, &lang(), &NoDynamicResolution);
        assert_eq!(literals(&resolved), ["Hello Steve and Apple"]);

        // Reordering with indexed slots.
        let nodes = parse_rawtext(
            r#"{"rawtext":[{"translate":"Hello %%2 and %%1","with":["Steve","Alex"]}]}"#,
        )
        .expect("parse");
        let resolved = resolve_rawtext(&nodes, &lang(), &NoDynamicResolution);
        assert_eq!(literals(&resolved), ["Hello Alex and Steve"]);

        // Missing translation key without slots renders the key verbatim.
        let nodes = parse_rawtext(r#"{"rawtext":[{"translate":"no.such.key"}]}"#).expect("parse");
        let resolved = resolve_rawtext(&nodes, &lang(), &NoDynamicResolution);
        assert_eq!(literals(&resolved), ["no.such.key"]);

        // A lang key whose template has a `%s` slot but no `with` arguments
        // omits the slot entirely ("the slot is not displayed").
        let nodes = parse_rawtext(r#"{"rawtext":[{"translate":"multiplayer.player.joined"}]}"#)
            .expect("parse");
        let resolved = resolve_rawtext(&nodes, &lang(), &NoDynamicResolution);
        assert_eq!(literals(&resolved), [" joined the game"]);
    }

    #[test]
    fn omits_slots_without_arguments_and_escapes_percent() {
        let nodes = parse_rawtext(r#"{"rawtext":[{"translate":"a %%1 b %%s c","with":[]}]}"#)
            .expect("parse");
        let resolved = resolve_rawtext(&nodes, &lang(), &NoDynamicResolution);
        assert_eq!(literals(&resolved), ["a  b  c"]);

        // `%%` before a non-slot character is a literal percent; the
        // lang-style slots work in raw templates too.
        let nodes = parse_rawtext(r#"{"rawtext":[{"translate":"50%% done: %s","with":["half"]}]}"#)
            .expect("parse");
        let resolved = resolve_rawtext(&nodes, &lang(), &NoDynamicResolution);
        assert_eq!(literals(&resolved), ["50% done: half"]);
    }

    #[test]
    fn resolves_lang_key_recursion_inside_translate() {
        let nodes = parse_rawtext(r#"{"rawtext":[{"translate":"nested.root"}]}"#).expect("parse");
        let resolved = resolve_rawtext(&nodes, &lang(), &NoDynamicResolution);
        assert_eq!(literals(&resolved), ["Root [deep]"]);

        // %1$s lang-style indexed slots through a lang template.
        let nodes =
            parse_rawtext(r#"{"rawtext":[{"translate":"greeting","with":["Steve","Alex"]}]}"#)
                .expect("parse");
        let resolved = resolve_rawtext(&nodes, &lang(), &NoDynamicResolution);
        assert_eq!(literals(&resolved), ["Hello Steve and Alex!"]);
    }

    /// Resolves a fixed set of selectors/scores for tests.
    struct FixedDynamic {
        selectors: &'static [(&'static str, &'static str)],
        scores: &'static [(&'static str, &'static str, &'static str)],
    }

    impl DynamicTextResolver for FixedDynamic {
        fn selector_name(&self, selector: &str) -> Option<String> {
            self.selectors
                .iter()
                .find(|(sel, _)| *sel == selector)
                .map(|(_, name)| (*name).to_owned())
        }

        fn score_value(&self, name: &str, objective: &str) -> Option<String> {
            self.scores
                .iter()
                .find(|(n, o, _)| *n == name && *o == objective)
                .map(|(_, _, v)| (*v).to_owned())
        }
    }

    #[test]
    fn resolves_dynamic_nodes_through_the_resolver() {
        let nodes = parse_rawtext(
            r#"{"rawtext":[{"text":"Hello, my name is "},{"selector":"@s"},{"score":{"name":"*","objective":"wiki:money"}}]}"#,
        )
        .expect("parse");

        let unresolved = resolve_rawtext(&nodes, &lang(), &NoDynamicResolution);
        assert_eq!(unresolved.len(), 3);
        assert_eq!(unresolved[0].as_literal(), Some("Hello, my name is "));
        assert_eq!(
            unresolved[1],
            ResolvedText::Unresolved(RawTextNode::Selector("@s".to_owned()))
        );
        assert_eq!(
            unresolved[2],
            ResolvedText::Unresolved(RawTextNode::Score {
                name: "*".to_owned(),
                objective: "wiki:money".to_owned()
            })
        );

        let dynamic = FixedDynamic {
            selectors: &[("@s", "Steve")],
            scores: &[("*", "wiki:money", "42")],
        };
        let resolved = resolve_rawtext(&nodes, &lang(), &dynamic);
        assert_eq!(literals(&resolved), ["Hello, my name is ", "Steve", "42"]);
    }

    #[test]
    fn preserves_translate_whose_args_are_dynamic() {
        let nodes = parse_rawtext(
            r#"{"rawtext":[{"translate":"Hello %%s and %%s","with":{"rawtext":[{"text":"Steve"},{"score":{"name":"*","objective":"wiki:money"}}]}}]}"#,
        )
        .expect("parse");

        // Without world data the whole translate stays unresolved...
        let unresolved = resolve_rawtext(&nodes, &lang(), &NoDynamicResolution);
        assert_eq!(unresolved.len(), 1);
        assert_eq!(unresolved[0], ResolvedText::Unresolved(nodes[0].clone()));

        // ...and a resolver with the data completes it.
        let dynamic = FixedDynamic {
            selectors: &[],
            scores: &[("*", "wiki:money", "42")],
        };
        let resolved = resolve_rawtext(&nodes, &lang(), &dynamic);
        assert_eq!(literals(&resolved), ["Hello Steve and 42"]);
    }

    #[test]
    fn bounds_total_resolved_output() {
        let nodes = parse_rawtext(&format!(
            r#"{{"rawtext":[{{"text":"{}"}}]}}"#,
            "x".repeat(crate::MAX_TRANSLATION_OUTPUT_BYTES + 100)
        ))
        .expect("parse");
        let resolved = resolve_rawtext(&nodes, &LangTable::default(), &NoDynamicResolution);
        let total: usize = resolved
            .iter()
            .map(|n| n.as_literal().map_or(0, str::len))
            .sum();
        assert!(total <= crate::MAX_TRANSLATION_OUTPUT_BYTES);
    }
}
