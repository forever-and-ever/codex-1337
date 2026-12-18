//! One untracked instruction source per trusted local Git clone.

use super::Config;
use super::ExecutorFileSystem;
use super::FileSystemSandboxContext;
use super::GetMetadataOptions;
use super::PathUri;
use super::ReadFileOptions;
use super::TurnEnvironmentSelection;
use codex_exec_server::LOCAL_ENVIRONMENT_ID;
use codex_git_utils::repository_identity;

pub(super) struct Discovered {
    pub(super) root: Option<PathUri>,
    pub(super) paths: Vec<PathUri>,
}

impl Discovered {
    /// Insert after the root winner even when only a child has a versioned file.
    pub(super) async fn sources(
        self,
        config: &Config,
        selection: &TurnEnvironmentSelection,
        fs: &dyn ExecutorFileSystem,
        sandbox: Option<&FileSystemSandboxContext>,
    ) -> Vec<(PathUri, ReadFileOptions)> {
        let mut sources: Vec<_> = self
            .paths
            .into_iter()
            .map(|p| (p, ReadFileOptions::default()))
            .collect();
        if let Some(root) = self.root
            && config.active_project.is_trusted()
            && selection.environment_id == LOCAL_ENVIRONMENT_ID
            && selection.cwd == PathUri::from_abs_path(&config.cwd)
            && let Some(path) = clone_file(&root, fs, sandbox).await
        {
            let after_root = sources
                .first()
                .is_some_and(|(p, _)| p.parent().as_ref() == Some(&root));
            sources.insert(
                usize::from(after_root),
                (
                    path,
                    ReadFileOptions {
                        follow_symlinks: false,
                    },
                ),
            );
        }
        sources
    }
}

async fn clone_file(
    root: &PathUri,
    fs: &dyn ExecutorFileSystem,
    sandbox: Option<&FileSystemSandboxContext>,
) -> Option<PathUri> {
    let checkout = root.to_abs_path().ok()?;
    // Resolve the logical checkout root, not a symlinked subdirectory or a remote path.
    let repo = tokio::task::spawn_blocking(move || repository_identity(checkout.as_path()))
        .await
        .ok()??;
    if !repo.relative_cwd.as_os_str().is_empty() {
        return None;
    }
    let path = PathUri::from_abs_path(&repo.common_dir.join("info/AGENTS.md"));
    let metadata = fs
        .get_metadata(
            &path,
            GetMetadataOptions {
                follow_symlinks: false,
            },
            sandbox,
        )
        .await
        .ok()?;
    (metadata.is_file && !metadata.is_symlink).then_some(path)
}
