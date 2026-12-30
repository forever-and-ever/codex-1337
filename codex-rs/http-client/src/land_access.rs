//! Desktop choices and the independently installed upper bound. Neither is a login.
use crate::disclosure::Scope;
use serde::Deserialize;
use serde::Serialize;
use std::fs;
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tools {
    ReadOnly,
    Workspace,
    FullAccess,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Access {
    pub id: String,
    pub providers: Scope,
    pub tools: Tools,
}

impl Scope {
    pub fn intersect(&self, ceiling: &Self) -> Self {
        Self {
            chatgpt: self.chatgpt && ceiling.chatgpt,
            claude: self.claude && ceiling.claude,
            openrouter: self.openrouter && ceiling.openrouter,
        }
    }
}

impl Access {
    fn read(directory: &Path, id: &str) -> io::Result<Self> {
        if id.len() != 24 || !id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(io::Error::other("Invalid land ID"));
        }
        let path = directory.join(format!("{id}.json"));
        let metadata = path.symlink_metadata()?;
        if !metadata.is_file() || metadata.len() > 4096 {
            return Err(io::Error::other("Invalid land access file"));
        }
        let access: Self = serde_json::from_slice(&fs::read(path)?)?;
        if access.id != id {
            return Err(io::Error::other(
                "Land access belongs to another installation",
            ));
        }
        Ok(access)
    }
}

/// Publishers supply their own policy as a final, independent ceiling.
/// Require both records for enrolled installations; never substitute a broader default.
#[derive(Debug, Eq, PartialEq)]
pub struct LandAccess {
    pub ceiling: Access,
    pub choice: Access,
}

impl LandAccess {
    pub fn read(ceilings: &Path, choices: &Path, id: &str) -> io::Result<Self> {
        Ok(Self {
            ceiling: Access::read(ceilings, id)?,
            choice: Access::read(choices, id)?,
        })
    }

    pub fn providers(&self, policy: &Scope) -> Scope {
        self.admitted().intersect(policy)
    }

    fn admitted(&self) -> Scope {
        self.choice.providers.intersect(&self.ceiling.providers)
    }

    pub fn effective(&self) -> Access {
        Access {
            id: self.choice.id.clone(),
            providers: self.admitted(),
            tools: self.choice.tools.min(self.ceiling.tools),
        }
    }
}
