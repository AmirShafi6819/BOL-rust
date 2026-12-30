//! Bedrock Edition rich-text formatting (`§0`–`§f`, Bedrock-exclusive material
//! colors `§g`–`§v`, styles `§k`/`§l`/`§o`/`§r`), `.lang` localization loader,
//! and rawtext (Raw Message JSON) decoding/resolution.
//!
//! **Critical Java vs Bedrock difference:** `§m` is Material Redstone (`#971607`)
//! and `§n` is Material Copper (`#B4684D`), NOT strikethrough/underline.

pub mod rawtext;

use std::collections::HashMap;

pub use rawtext::{
    DynamicTextResolver, MAX_JSON_DEPTH, MAX_RAWTEXT_BYTES, MAX_RAWTEXT_DEPTH, MAX_RAWTEXT_NODES,
    NoDynamicResolution, RawTextError, RawTextNode, ResolvedText, parse_rawtext, resolve_rawtext,
};

/// Maximum recursive `%key` expansion depth to guard against cyclic payloads.
pub const MAX_TRANSLATION_DEPTH: usize = 8;

/// Maximum expanded output bytes allowed from a single [`LangTable::format`] call
/// (guards against branching "billion laughs" DAG expansion).
pub const MAX_TRANSLATION_OUTPUT_BYTES: usize = 16_384;

/// Maximum recursive expansion steps allowed from a single [`LangTable::format`] call.
pub const MAX_TRANSLATION_STEPS: usize = 64;

/// An RGB color defined by a Bedrock `§` formatting code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// Maps a Bedrock `§` color code character to its RGB color.
#[must_use]
pub const fn color_for_code(ch: char) -> Option<Rgb> {
    match ch.to_ascii_lowercase() {
        '0' => Some(Rgb(0x00, 0x00, 0x00)), // black
        '1' => Some(Rgb(0x00, 0x00, 0xAA)), // dark_blue
        '2' => Some(Rgb(0x00, 0xAA, 0x00)), // dark_green
        '3' => Some(Rgb(0x00, 0xAA, 0xAA)), // dark_aqua
        '4' => Some(Rgb(0xAA, 0x00, 0x00)), // dark_red
        '5' => Some(Rgb(0xAA, 0x00, 0xAA)), // dark_purple
        '6' => Some(Rgb(0xFF, 0xAA, 0x00)), // gold
        '7' => Some(Rgb(0xAA, 0xAA, 0xAA)), // gray
        '8' => Some(Rgb(0x55, 0x55, 0x55)), // dark_gray
        '9' => Some(Rgb(0x55, 0x55, 0xFF)), // blue
        'a' => Some(Rgb(0x55, 0xFF, 0x55)), // green
        'b' => Some(Rgb(0x55, 0xFF, 0xFF)), // aqua
        'c' => Some(Rgb(0xFF, 0x55, 0x55)), // red
        'd' => Some(Rgb(0xFF, 0x55, 0xFF)), // light_purple
        'e' => Some(Rgb(0xFF, 0xFF, 0x55)), // yellow
        'f' => Some(Rgb(0xFF, 0xFF, 0xFF)), // white
        // Bedrock-only material colors (§m and §n are colors, NOT styles!)
        'g' => Some(Rgb(0xDD, 0xD6, 0x05)), // minecoin_gold
        'h' => Some(Rgb(0xE3, 0xD4, 0xD1)), // material_quartz
        'i' => Some(Rgb(0xCE, 0xCA, 0xCA)), // material_iron
        'j' => Some(Rgb(0x44, 0x3A, 0x3B)), // material_netherite
        'm' => Some(Rgb(0x97, 0x16, 0x07)), // material_redstone
        'n' => Some(Rgb(0xB4, 0x68, 0x4D)), // material_copper
        'p' => Some(Rgb(0xDE, 0xB1, 0x2D)), // material_gold
        'q' => Some(Rgb(0x47, 0xA0, 0x36)), // material_emerald
        's' => Some(Rgb(0x2C, 0xBA, 0xA8)), // material_diamond
        't' => Some(Rgb(0x21, 0x49, 0x7B)), // material_lapis
        'u' => Some(Rgb(0x9A, 0x5C, 0xC6)), // material_amethyst
        'v' => Some(Rgb(0xEB, 0x71, 0x14)), // material_resin
        _ => None,
    }
}

/// Active styling applied to a formatted text span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextStyle {
    /// Active foreground color, if set.
    pub color: Option<Rgb>,
    /// Bold (`§l`).
    pub bold: bool,
    /// Italic (`§o`).
    pub italic: bool,
    /// Obfuscated (`§k`).
    pub obfuscated: bool,
}

/// A contiguous run of text sharing one [`TextStyle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSpan {
    /// Unescaped text slice for this span.
    pub text: String,
    /// Style active across `text`.
    pub style: TextStyle,
}

/// Parses a Bedrock `§`-formatted string into contiguous styled spans.
#[must_use]
pub fn parse_formatted_text(input: &str) -> Vec<TextSpan> {
    let mut spans = Vec::new();
    let mut style = TextStyle::default();
    let mut buf = String::new();
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '§' {
            if let Some(&code) = chars.peek() {
                chars.next();
                if !buf.is_empty() {
                    spans.push(TextSpan {
                        text: std::mem::take(&mut buf),
                        style,
                    });
                }
                if let Some(color) = color_for_code(code) {
                    style.color = Some(color);
                } else {
                    match code.to_ascii_lowercase() {
                        'k' => style.obfuscated = true,
                        'l' => style.bold = true,
                        'o' => style.italic = true,
                        'r' => style = TextStyle::default(),
                        _ => {}
                    }
                }
                continue;
            }
        }
        buf.push(ch);
    }

    if !buf.is_empty() {
        spans.push(TextSpan { text: buf, style });
    }
    spans
}

/// Bedrock `.lang` key-value localization table with cycle-safe `%key` expansion.
#[derive(Debug, Clone, Default)]
pub struct LangTable {
    entries: HashMap<String, String>,
}

impl LangTable {
    /// Parses a Bedrock `.lang` file (`key=value`, stripping `#` comments and `\r`).
    #[must_use]
    pub fn parse(content: &str) -> Self {
        let mut entries = HashMap::new();
        for raw_line in content.lines() {
            let line = raw_line.trim_end_matches('\r');
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((key, val)) = line.split_once('=') {
                let value = val.split("\t#").next().unwrap_or(val);
                entries.insert(key.trim().to_owned(), value.to_owned());
            }
        }
        Self { entries }
    }

    /// Returns the raw template string for `key`.
    #[must_use]
    pub fn get_raw(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    /// Formats `key` with positional arguments (`%1`, `%1$s`, `%2`, ..., `%s`), escaping `%%`
    /// and recursively expanding `%other.key` tokens up to [`MAX_TRANSLATION_DEPTH`],
    /// [`MAX_TRANSLATION_STEPS`], and [`MAX_TRANSLATION_OUTPUT_BYTES`].
    #[must_use]
    pub fn format(&self, key: &str, args: &[&str]) -> String {
        let mut out = String::new();
        let mut steps_left = MAX_TRANSLATION_STEPS;
        self.format_inner(key, args, 0, &mut steps_left, &mut out);
        out
    }

    fn push_bounded(out: &mut String, s: &str) {
        let rem = MAX_TRANSLATION_OUTPUT_BYTES.saturating_sub(out.len());
        if rem == 0 {
            return;
        }
        if s.len() <= rem {
            out.push_str(s);
        } else {
            let mut end = rem;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            out.push_str(&s[..end]);
        }
    }

    fn format_inner(
        &self,
        key: &str,
        args: &[&str],
        depth: usize,
        steps_left: &mut usize,
        out: &mut String,
    ) {
        let Some(template) = self.entries.get(key) else {
            Self::push_bounded(out, key);
            return;
        };
        if depth >= MAX_TRANSLATION_DEPTH || *steps_left == 0 {
            Self::push_bounded(out, template);
            return;
        }
        *steps_left -= 1;
        let mut chars = template.chars().peekable();
        let mut next_arg = 0usize;

        while let Some(ch) = chars.next() {
            if out.len() >= MAX_TRANSLATION_OUTPUT_BYTES {
                return;
            }
            if ch != '%' {
                let mut buf = [0u8; 4];
                Self::push_bounded(out, ch.encode_utf8(&mut buf));
                continue;
            }
            match chars.peek().copied() {
                Some('%') => {
                    chars.next();
                    Self::push_bounded(out, "%");
                }
                Some(d) if d.is_ascii_digit() => {
                    let mut num = String::new();
                    while let Some(&c) = chars.peek() {
                        if c.is_ascii_digit() {
                            num.push(c);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    // Consume optional Bedrock positional suffix `$s` (e.g. `%1$s`).
                    let had_dollar_s = if chars.peek() == Some(&'$') {
                        let mut look = chars.clone();
                        look.next();
                        if look.peek() == Some(&'s') {
                            chars.next();
                            chars.next();
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if let Ok(idx) = num.parse::<usize>()
                        && idx >= 1
                        && let Some(arg) = args.get(idx - 1)
                    {
                        Self::push_bounded(out, arg);
                    } else {
                        Self::push_bounded(out, "%");
                        Self::push_bounded(out, &num);
                        if had_dollar_s {
                            Self::push_bounded(out, "$s");
                        }
                    }
                }
                Some(c) if c.is_ascii_alphanumeric() || c == '_' => {
                    let mut ref_key = String::new();
                    while let Some(&nc) = chars.peek() {
                        if nc.is_ascii_alphanumeric() || nc == '_' || nc == '.' {
                            ref_key.push(nc);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if ref_key == "s" {
                        if let Some(arg) = args.get(next_arg) {
                            Self::push_bounded(out, arg);
                            next_arg += 1;
                        } else {
                            Self::push_bounded(out, "%s");
                        }
                    } else if self.entries.contains_key(&ref_key) {
                        self.format_inner(&ref_key, args, depth + 1, steps_left, out);
                    } else {
                        Self::push_bounded(out, "%");
                        Self::push_bounded(out, &ref_key);
                    }
                }
                _ => Self::push_bounded(out, "%"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bedrock_material_codes_are_colors_not_styles() {
        let spans = parse_formatted_text("§mRedstone §nCopper §vResin §lBold§rPlain");
        assert_eq!(spans[0].style.color, Some(Rgb(0x97, 0x16, 0x07)));
        assert_eq!(spans[1].style.color, Some(Rgb(0xB4, 0x68, 0x4D)));
        assert_eq!(spans[2].style.color, Some(Rgb(0xEB, 0x71, 0x14)));
        assert!(spans[3].style.bold);
        assert_eq!(spans[4].style, TextStyle::default());
        assert_eq!(spans[4].text, "Plain");
    }

    #[test]
    fn lang_table_substitutes_and_stops_cycles() {
        let lang = LangTable::parse(
            "# comment\ngreeting=Hello %1$s, welcome to %server.name (%world)!\nserver.name=BOL\nworld=Bedrock\nloop=%loop\n",
        );
        assert_eq!(
            lang.format("greeting", &["Alex"]),
            "Hello Alex, welcome to BOL (Bedrock)!"
        );
        assert_eq!(lang.format("missing.key", &[]), "missing.key");
        assert_eq!(lang.format("loop", &[]), "%loop");
    }

    #[test]
    fn lang_table_bounds_dag_expansion_bomb() {
        let bomb = LangTable::parse(
            "a=%b%b%b%b%b\nb=%c%c%c%c%c\nc=%d%d%d%d%d\nd=%e%e%e%e%e\ne=%f%f%f%f%f\nf=BOOM\n",
        );
        let out = bomb.format("a", &[]);
        assert!(out.len() <= MAX_TRANSLATION_OUTPUT_BYTES);
    }
}
