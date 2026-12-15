//! Human-facing annotations on a logical thread, outside the conversation history.

use icu_properties::CodePointMapData;
use icu_properties::CodePointSetData;
use icu_properties::props::DefaultIgnorableCodePoint;
use icu_properties::props::GeneralCategory;
use icu_properties::props::JoinControl;
use icu_properties::props::VariationSelector;
use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthChar;
use unicode_width::UnicodeWidthStr;

pub mod inline;

pub const MAX_PINS: usize = 4;
pub const MAX_KEY_BYTES: usize = 32;
pub const MAX_TEXT_BYTES: usize = 4096;
pub const MAX_LINES: usize = 40;
pub const MAX_COLUMNS: usize = 48;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export_to = "v2/")]
pub struct Pin {
    pub key: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export_to = "v2/")]
pub struct PinBoard {
    #[ts(type = "number")]
    pub revision: i64,
    pub pins: Vec<Pin>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, TS)]
pub struct ThreadPinsUpdatedEvent {
    pub thread_id: crate::ThreadId,
    pub board: PinBoard,
}

impl PinBoard {
    /// Check an externally supplied snapshot before trusting its text or revision.
    pub fn validate(&self) -> Result<(), String> {
        if self.pins.len() > MAX_PINS {
            return Err(format!("A thread can have at most {MAX_PINS} pins."));
        }
        if self.revision < 0
            || self.revision.unsigned_abs() < self.pins.len() as u64
            || (self.revision == 1 && self.pins.is_empty())
        {
            return Err("Invalid pin board revision.".into());
        }
        for (index, pin) in self.pins.iter().enumerate() {
            validate_key(&pin.key)?;
            validate_text(&pin.text)?;
            if self.pins[..index].iter().any(|prior| prior.key == pin.key) {
                return Err("Pin board contains duplicate keys.".into());
            }
        }
        Ok(())
    }

    /// Replace a pin in place, append a new pin, or delete a pin with empty text.
    /// Returns whether the board changed.
    pub fn set(&mut self, key: &str, text: &str) -> Result<bool, String> {
        validate_key(key)?;
        let index = self.pins.iter().position(|pin| pin.key == key);
        let revision = || {
            self.revision
                .checked_add(1)
                .ok_or_else(|| "Pin revision exhausted.".to_string())
        };
        let revision = match (index, text) {
            (None, "") => return Ok(false),
            (Some(index), "") => {
                let revision = revision()?;
                self.pins.remove(index);
                revision
            }
            (Some(index), text) if self.pins[index].text == text => return Ok(false),
            (Some(index), text) => {
                validate_text(text)?;
                let revision = revision()?;
                self.pins[index].text = text.to_string();
                revision
            }
            (None, text) => {
                if self.pins.len() >= MAX_PINS {
                    return Err(format!("A thread can have at most {MAX_PINS} pins."));
                }
                validate_text(text)?;
                let revision = revision()?;
                self.pins.push(Pin {
                    key: key.to_string(),
                    text: text.to_string(),
                });
                revision
            }
        };
        self.revision = revision;
        Ok(true)
    }
}

fn validate_key(key: &str) -> Result<(), String> {
    if key.is_empty()
        || key.len() > MAX_KEY_BYTES
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(format!(
            "Pin key must be 1–{MAX_KEY_BYTES} ASCII letters, digits, underscores, or hyphens."
        ));
    }
    Ok(())
}

fn measure(line: &str) -> Result<(usize, bool), String> {
    use GeneralCategory as Category;
    let category = CodePointMapData::<Category>::new();
    let ignorable = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    let join_control = CodePointSetData::new::<JoinControl>();
    let variation_selector = CodePointSetData::new::<VariationSelector>();
    let mut visible = false;
    let mut columns = 0;
    for grapheme in line.graphemes(/*is_extended*/ true) {
        let mut has_base = false;
        // Match Ratatui's separate terminal cells for halfwidth sound marks.
        let mut halfwidth_sound_marks = 0;
        for ch in grapheme.chars() {
            let kind = category.get(ch);
            let shaping = join_control.contains(ch) || variation_selector.contains(ch);
            if !shaping
                && (ignorable.contains(ch)
                    || matches!(
                        kind,
                        Category::Control
                            | Category::Format
                            | Category::LineSeparator
                            | Category::ParagraphSeparator
                    ))
            {
                return Err("Pin text contains an unsafe control or format character.".into());
            }
            let halfwidth_sound_mark = matches!(ch, '\u{FF9E}' | '\u{FF9F}');
            halfwidth_sound_marks += usize::from(halfwidth_sound_mark);
            // Whitespace, the blank Braille cell, and detached marks are not text.
            has_base |= !shaping
                && !matches!(
                    kind,
                    Category::SpaceSeparator
                        | Category::NonspacingMark
                        | Category::EnclosingMark
                        | Category::SpacingMark
                )
                && ch != '\u{2800}'
                && (halfwidth_sound_mark || ch.width().is_some_and(|width| width > 0));
        }
        let width = grapheme.width() + halfwidth_sound_marks;
        if width == 0 {
            return Err("Pin text contains a detached zero-width character.".into());
        }
        visible |= has_base;
        columns += width;
    }
    Ok((columns, visible))
}

fn validate_text(text: &str) -> Result<(), String> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(format!("Pin text exceeds {MAX_TEXT_BYTES} UTF-8 bytes."));
    }
    let mut visible = false;
    for (index, line) in text.split('\n').enumerate() {
        if index == MAX_LINES {
            return Err(format!("Pin text exceeds {MAX_LINES} lines."));
        }
        let rendered = inline::PinLine::parse(line)?;
        visible |= rendered.visible;
        if rendered.columns > MAX_COLUMNS {
            return Err(format!(
                "Rendered pin lines may be at most {MAX_COLUMNS} columns wide."
            ));
        }
    }
    if !visible {
        return Err("Pin text must contain visible text.".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "pins_tests.rs"]
mod tests;
