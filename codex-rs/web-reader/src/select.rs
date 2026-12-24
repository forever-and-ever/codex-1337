//! Selection returns source positions, never generated prose.
use crate::document::Document;
use std::collections::BTreeSet;

#[derive(Clone)]
pub enum Query {
    Overview,
    Sequence,
    Find(String),
    Focus(String),
}

pub struct Selection {
    pub positions: Vec<usize>,
    pub matches: Option<usize>,
}

pub trait Selector {
    fn select(&self, doc: &Document, question: &str) -> Vec<usize>;
}

pub struct Lexical;

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '-'))
        .map(|s| s.trim_matches('-'))
        .filter(|s| !s.is_empty())
}

impl Selector for Lexical {
    fn select(&self, doc: &Document, question: &str) -> Vec<usize> {
        let question = question.to_lowercase();
        let terms: BTreeSet<_> = words(&question).take(32).collect();
        let mut frequency = vec![0; terms.len()];
        let terms: Vec<_> = terms.into_iter().collect();
        let mut candidates = Vec::new();
        for (index, block) in doc.blocks.iter().enumerate() {
            let text = block.text.to_lowercase();
            let mut hits = 0_u32;
            for word in words(&text) {
                if let Ok(i) = terms.binary_search(&word) {
                    hits |= 1 << i;
                }
            }
            let phrase = text.contains(&question);
            if hits == 0 && !phrase {
                continue;
            }
            for (i, count) in frequency.iter_mut().enumerate() {
                if hits & (1 << i) != 0 {
                    *count += 1;
                }
            }
            candidates.push((index, hits, phrase));
        }
        // Rare matching terms matter more than connective tissue. No site or language lists.
        let scores: Vec<_> = frequency
            .iter()
            .map(|&n| (1_usize + doc.blocks.len() / (1 + n)).ilog2())
            .collect();
        let mut ranked = Vec::with_capacity(candidates.len());
        for (index, hits, phrase) in candidates {
            let mut score = if phrase { 256 } else { 0 };
            for (i, weight) in scores.iter().enumerate() {
                if hits & (1 << i) != 0 {
                    score += (weight + 1).pow(2);
                }
            }
            let block = &doc.blocks[index];
            score = score * 4 + u32::from(block.level.is_some()) + 2 * u32::from(!block.secondary);
            ranked.push((std::cmp::Reverse(score), index));
        }
        ranked.sort_unstable();
        let best = ranked.first().map_or(0, |(score, _)| score.0);
        ranked
            .into_iter()
            .take_while(|(score, _)| score.0 * 4 >= best)
            .map(|(_, index)| index)
            .collect()
    }
}

impl Query {
    pub fn from_fields(find: Option<String>, focus: Option<String>) -> Result<Self, &'static str> {
        let check = |s: String| {
            if s.trim().is_empty() || s.len() > 512 {
                Err("Use 1–512 bytes of nonblank text.")
            } else {
                Ok(s)
            }
        };
        match (find, focus) {
            (None, None) => Ok(Self::Sequence),
            (Some(_), Some(_)) => Err("Choose find or focus, not both."),
            (None, Some(s)) => Ok(Self::Focus(check(s)?)),
            (Some(s), None) => Ok(Self::Find(check(s)?)),
        }
    }

    pub fn select(&self, doc: &Document, selector: &impl Selector) -> Selection {
        let blocks = &doc.blocks;
        let mut positions = match self {
            Self::Sequence => (0..blocks.len()).collect(),
            Self::Overview => blocks
                .iter()
                .enumerate()
                .filter_map(|(i, b)| (!b.secondary).then_some(i))
                .collect(),
            Self::Focus(q) => selector.select(doc, q),
            Self::Find(q) => {
                // Also match across the size split within an original paragraph or code sample.
                let mut hits = Vec::new();
                for (i, b) in blocks.iter().enumerate() {
                    let mut text = b.text.clone();
                    for next in &blocks[i + 1..] {
                        if !next.continued || text.len() >= b.text.len() + q.len() {
                            break;
                        }
                        text.push_str(&next.text);
                    }
                    if text.find(q).is_some_and(|offset| offset < b.text.len()) {
                        hits.push(i);
                    }
                }
                hits
            }
        };
        let matches = matches!(self, Self::Focus(_) | Self::Find(_)).then_some(positions.len());
        if positions.is_empty() && matches!(self, Self::Overview) {
            positions.extend(0..blocks.len());
        }
        Selection { positions, matches }
    }
}
