//! One append-only update with two equivalent model-visible spellings.
use crate::count_o200k_text;

/// The cheaper complete rendering, with its matching caller state. The full
/// replacement wins ties: it does not require interpreting earlier text.
/// Cost is local o200k text tokens, not a prediction of provider billing.
#[must_use]
pub struct TextAmendment<T>(AmendmentForm, T);

pub enum AmendmentForm {
    Replacement,
    Delta,
}

impl<T> TextAmendment<T> {
    /// Only offer a replacement that supersedes the same facts as the delta.
    /// Markers are included because token boundaries can cross their edges.
    pub fn cheapest(
        markers: (&str, &str),
        replacement: T,
        delta: T,
        body: impl Fn(&T) -> &str,
    ) -> Self {
        let (open, close) = markers;
        let cost = |candidate: &T| {
            let text = body(candidate);
            if open.is_empty() && close.is_empty() {
                count_o200k_text(text)
            } else {
                count_o200k_text(&format!("{open}{text}{close}"))
            }
        };
        if cost(&delta) < cost(&replacement) {
            Self(AmendmentForm::Delta, delta)
        } else {
            Self(AmendmentForm::Replacement, replacement)
        }
    }

    pub fn into_parts(self) -> (AmendmentForm, T) {
        (self.0, self.1)
    }

    pub fn into_inner(self) -> T {
        self.1
    }
}
