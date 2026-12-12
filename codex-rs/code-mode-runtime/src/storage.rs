use std::collections::BTreeMap;
use std::collections::HashMap;
use std::mem::take;
use std::sync::Arc;

use serde_json::Value;

const MAX_FUNCTIONS: usize = 64;

type Values = HashMap<String, Arc<Value>>;
type Functions = BTreeMap<LibraryName, Arc<str>>;

#[derive(Default)]
pub(crate) struct SessionStorage {
    values: Values,
    library: Arc<Functions>,
}

#[derive(Clone, Default)]
pub(crate) struct CellStorage {
    values: Values,
    value_writes: Values,
    pub(crate) library: CellLibrary,
}

#[derive(Debug, Default)]
pub(crate) struct StorageWrites {
    pub(crate) values: Values,
    library: Option<LibraryWrite>,
}

#[derive(Clone, Default)]
pub(crate) struct CellLibrary {
    base: Arc<Functions>,
    edited: Option<Arc<Functions>>,
}

#[derive(Debug)]
struct LibraryWrite {
    base: Arc<Functions>,
    edited: Arc<Functions>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct LibraryName(String);

pub(crate) enum LibraryEdit {
    Define(Arc<str>),
    Replace(Arc<str>),
    Drop,
}

impl LibraryName {
    pub(crate) const MAX_LEN: usize = 64;
    pub(crate) const INVALID: &str =
        "library name must be 1 to 64 ASCII letters, digits, underscores, or hyphens";

    pub(crate) fn parse(name: String) -> Result<Self, &'static str> {
        if name.is_empty()
            || name.len() > Self::MAX_LEN
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(Self::INVALID);
        }
        Ok(Self(name))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl SessionStorage {
    pub(crate) fn snapshot(&self) -> CellStorage {
        CellStorage {
            values: self.values.clone(),
            value_writes: Values::new(),
            library: CellLibrary {
                base: Arc::clone(&self.library),
                edited: None,
            },
        }
    }

    pub(crate) fn commit(&mut self, writes: StorageWrites) -> Option<&'static str> {
        self.values.extend(writes.values);
        let LibraryWrite { base, edited } = writes.library?;
        if Arc::ptr_eq(&self.library, &base) {
            self.library = edited;
            None
        } else {
            Some("Library changed in another cell; retry the edits in a fresh cell")
        }
    }
}

impl CellStorage {
    pub(crate) fn store(&mut self, key: String, value: Arc<Value>) {
        self.values.insert(key.clone(), Arc::clone(&value));
        self.value_writes.insert(key, value);
    }

    pub(crate) fn load(&self, key: &str) -> Option<&Arc<Value>> {
        self.values.get(key)
    }

    pub(crate) fn take_writes(&mut self) -> StorageWrites {
        StorageWrites {
            values: take(&mut self.value_writes),
            library: self.library.edited.take().map(|edited| LibraryWrite {
                base: Arc::clone(&self.library.base),
                edited,
            }),
        }
    }
}

impl CellLibrary {
    fn entries(&self) -> &Functions {
        self.edited.as_ref().unwrap_or(&self.base)
    }

    pub(crate) fn list(&self) -> impl Iterator<Item = (&str, usize)> {
        self.entries()
            .iter()
            .map(|(name, source)| (name.as_str(), source.len()))
    }

    pub(crate) fn source(&self, name: &LibraryName) -> Option<&Arc<str>> {
        self.entries().get(name)
    }

    pub(crate) fn edit(&mut self, name: LibraryName, edit: LibraryEdit) -> Result<(), String> {
        let exists = self.entries().contains_key(&name);
        match edit {
            LibraryEdit::Define(_) if exists => {
                return Err(format!(
                    "library entry {:?} already exists; use replace()",
                    name.as_str()
                ));
            }
            LibraryEdit::Replace(_) | LibraryEdit::Drop if !exists => {
                return Err(format!("unknown library entry {:?}", name.as_str()));
            }
            LibraryEdit::Define(_) if self.entries().len() == MAX_FUNCTIONS => {
                return Err(format!("library is full ({MAX_FUNCTIONS} functions)"));
            }
            _ => {}
        }

        let entries = Arc::make_mut(self.edited.get_or_insert_with(|| Arc::clone(&self.base)));
        match edit {
            LibraryEdit::Define(source) | LibraryEdit::Replace(source) => {
                entries.insert(name, source);
            }
            LibraryEdit::Drop => {
                entries.remove(&name);
            }
        }
        Ok(())
    }
}
