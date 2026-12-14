//! A read entry below a write is a restriction. Filtering the positive
//! entries of the reply alone loses that boundary when the client omits it.
use super::resolve_permission_path;
use codex_protocol::permissions::FileSystemAccessMode;
use codex_protocol::permissions::FileSystemPath;
use codex_protocol::permissions::FileSystemSandboxEntry;
use codex_protocol::permissions::FileSystemSandboxPolicy;
use codex_protocol::permissions::FileSystemSandboxPolicyContext;
use codex_protocol::permissions::FileSystemSpecialPath;

pub(super) fn constrain(
    request: &[FileSystemSandboxEntry],
    entries: Vec<FileSystemSandboxEntry>,
    context: &FileSystemSandboxPolicyContext<'_>,
) -> Option<Vec<FileSystemSandboxEntry>> {
    if !entries.iter().any(|e| e.access.can_write()) {
        return Some(entries);
    }
    let mut granted = FileSystemSandboxPolicy::restricted(entries);
    for entry in request {
        if entry.access != FileSystemAccessMode::Read || granted.entries.contains(entry) {
            continue;
        }
        let Some(path) = resolve_permission_path(&entry.path, context) else {
            if matches!(
                entry.path,
                FileSystemPath::Special {
                    value: FileSystemSpecialPath::Tmpdir
                }
            ) {
                // Until the executor identifies its temp directory we cannot
                // tell whether copying the read would narrow or expand access.
                return None;
            }
            continue;
        };
        if entry
            .access
            .restriction_on(granted.resolve_access(&path, context))
            .is_some()
        {
            granted.entries.push(entry.clone());
        }
    }
    Some(granted.entries)
}
