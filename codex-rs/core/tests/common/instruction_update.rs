//! Read the actual wire update independently of the renderer. Scenario tests
//! assert the resulting instructions, not a particular economical spelling.

pub enum InstructionUpdate<'a> {
    Replace(&'a str),
    Revoke,
    Patch(&'a str),
}

impl<'a> InstructionUpdate<'a> {
    pub fn parse(text: &'a str, id: &str) -> Option<Self> {
        let body = text
            .strip_prefix("<instruction_diff>\n")?
            .strip_suffix("</instruction_diff>")?;
        let (header, rest) = body.split_once('\n')?;
        if header == format!("Revoke {id} instructions.") && rest.is_empty() {
            Some(Self::Revoke)
        } else if header == format!("Replace {id} instructions in full:") {
            rest.strip_suffix('\n').map(Self::Replace)
        } else if header
            == format!(
                "Apply this update to the previously supplied {id} instructions; unchanged instructions remain in force."
            )
        {
            Some(Self::Patch(rest))
        } else {
            None
        }
    }

    pub fn apply(&self, before: &str) -> String {
        match self {
            Self::Replace(text) => (*text).to_owned(),
            Self::Revoke => String::new(),
            Self::Patch(patch) => diffy::apply(
                before,
                &diffy::Patch::from_str(patch).expect("valid unified patch"),
            )
            .expect("patch matches its predecessor"),
        }
    }

    pub fn introduces(&self, text: &str) -> bool {
        match self {
            Self::Replace(full) => full.contains(text),
            Self::Revoke => false,
            Self::Patch(patch) => patch.lines().skip(2).any(|line| {
                line.strip_prefix('+')
                    .is_some_and(|added| added.contains(text))
            }),
        }
    }
}
