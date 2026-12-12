//! Scope Jira requests to the server's filesystem. The shared notebook owns
//! revision checks, locking, and dependency rewrites for both the MCP and pane.

use codex_app_server_protocol::JiraAction;
use codex_app_server_protocol::JiraCategory;
use codex_app_server_protocol::JiraIssue;
use codex_app_server_protocol::JiraKey;
use codex_app_server_protocol::JiraResult;
use codex_app_server_protocol::JiraRevision;
use codex_app_server_protocol::ThreadJiraResponse;
#[cfg(target_os = "linux")]
use codex_uds::xdg_state_directory;
use codex_utils_path_uri::LegacyAppPathString;
use jira_at_home_store::Expectation;
use jira_at_home_store::IssueBody;
use jira_at_home_store::IssueCategory;
use jira_at_home_store::IssueKey;
use jira_at_home_store::IssueSlug;
use jira_at_home_store::IssueStore;
use jira_at_home_store::Revision;
use jira_at_home_store::StoreError;
use std::path::Path;
use std::path::PathBuf;

const MAX_BODY_BYTES: usize = 1024 * 1024;

mod scope;

pub(crate) fn execute(
    cwd: &Path,
    expected_scope: Option<&str>,
    action: JiraAction,
) -> Result<ThreadJiraResponse, String> {
    let state = durable_state_dir().ok_or("Jira-at-home has no durable state directory on this server platform; /tmp fallback is deliberately refused")?;
    if expected_scope.is_none() && !matches!(action, JiraAction::List { cursor: None, .. }) {
        return Err("Open the issue list before reading or changing issues".into());
    }
    let scope = scope::Scope::open(cwd, &state, expected_scope)?;
    let result = match action {
        JiraAction::List {
            cursor,
            limit,
            recursive,
        } => scope.list(cursor.as_deref(), limit, recursive)?,
        action => {
            let project = match &action {
                JiraAction::Read { key } | JiraAction::Save { key, .. } => key.project.as_ref(),
                JiraAction::Delete { revision } => revision.key.project.as_ref(),
                JiraAction::List { .. } => unreachable!("lists are handled by the browsing scope"),
            };
            scope.store(project)?.execute(action)?
        }
    };
    Ok(ThreadJiraResponse {
        project: LegacyAppPathString::from_string(scope.cwd.display().to_string()),
        scope: scope.token,
        result,
    })
}

fn durable_state_dir() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        xdg_state_directory()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

struct Store {
    root: PathBuf,
    project: Option<LegacyAppPathString>,
}

impl Store {
    fn notebook(&self) -> IssueStore {
        IssueStore::at(self.root.clone())
    }

    fn key(&self, key: &JiraKey) -> Result<IssueKey, String> {
        if key.project != self.project {
            return Err("Issue project cannot be changed by an edit".into());
        }
        let category = match key.category {
            JiraCategory::Bug => IssueCategory::Bug,
            JiraCategory::Feature => IssueCategory::Feature,
        };
        let slug = IssueSlug::parse(&key.slug).map_err(|error| error.to_string())?;
        Ok(IssueKey::new(category, slug))
    }

    fn catalog(&self) -> Result<Vec<(String, JiraKey)>, String> {
        let keys = self.notebook().keys().map_err(|error| error.to_string())?;
        Ok(keys
            .into_iter()
            .map(|key| {
                let category = match key.category {
                    IssueCategory::Bug => JiraCategory::Bug,
                    IssueCategory::Feature => JiraCategory::Feature,
                };
                let selector = JiraKey {
                    project: self.project.clone(),
                    category,
                    slug: key.slug.as_str().to_owned(),
                };
                (key.to_string(), selector)
            })
            .collect())
    }

    fn read(&self, key: &JiraKey) -> Result<JiraIssue, String> {
        let note = self
            .notebook()
            .snapshot(&self.key(key)?, MAX_BODY_BYTES as u64)
            .map_err(|error| match error {
                StoreError::IssueTooLarge(..) => {
                    "Issue exceeds the 1 MiB browser limit; edit it in the store directly"
                        .to_owned()
                }
                _ => error.to_string(),
            })?;
        Ok(JiraIssue {
            revision: JiraRevision {
                key: key.clone(),
                epic: note.epic.map(|epic| epic.to_string()),
                version: note.revision.into_string(),
            },
            body: note.body,
        })
    }

    fn guard(&self, revision: JiraRevision) -> Result<(IssueKey, Revision), String> {
        let key = self.key(&revision.key)?;
        let expected = Revision::try_from(revision.version).map_err(|error| error.to_string())?;
        Ok((key, expected))
    }

    fn execute(&self, action: JiraAction) -> Result<JiraResult, String> {
        match action {
            JiraAction::List { .. } => unreachable!("lists are handled by the browsing scope"),
            JiraAction::Read { key } => Ok(JiraResult::Issue {
                issue: self.read(&key)?,
            }),
            JiraAction::Delete { revision } => {
                let (key, expected) = self.guard(revision)?;
                self.notebook()
                    .delete(key, Some(&expected))
                    .map_err(|error| error.to_string())?;
                Ok(JiraResult::Deleted)
            }
            JiraAction::Save {
                previous,
                key,
                body,
            } => {
                if body.len() > MAX_BODY_BYTES {
                    return Err("Issue body exceeds the 1 MiB browser limit; nothing saved".into());
                }
                let target = self.key(&key)?;
                let note = IssueBody::parse(&body).map_err(|error| error.to_string())?;
                let store = self.notebook();
                let receipt = match previous {
                    Some(previous) => {
                        let (source, expected) = self.guard(previous)?;
                        store.edit(&source, &expected, target, note)
                    }
                    None => store.save(target, /*epic*/ None, note, Expectation::Absent),
                }
                .map_err(|error| match error {
                    StoreError::AlreadyExists(name) => {
                        format!("Issue {name} already exists; choose another slug")
                    }
                    _ => error.to_string(),
                })?;
                // A second read could return another editor's intervening change
                // paired with that editor's revision, not the draft we committed.
                Ok(JiraResult::Issue {
                    issue: JiraIssue {
                        revision: JiraRevision {
                            key,
                            epic: receipt.epic.map(|epic| epic.to_string()),
                            version: receipt.revision.into_string(),
                        },
                        body,
                    },
                })
            }
        }
    }
}

#[cfg(test)]
#[path = "jira_store_tests.rs"]
mod tests;
