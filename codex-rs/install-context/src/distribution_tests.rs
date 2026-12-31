use super::*;
use pretty_assertions::assert_eq;

#[test]
fn manifest_selects_channel_revision_and_reload_target() {
    let root = tempfile::tempdir().unwrap();
    let production = root.path().join("distributions");
    let staging = root.path().join("staging/distributions");
    let host = root.path().join("channels/production/pinned");
    std::fs::create_dir_all(host.join("bin")).unwrap();
    std::fs::write(host.join(MANIFEST_FILENAME), "tui_revision=23\n").unwrap();
    let executable = host.join("bin/codex");
    assert_eq!(Distribution::pinned_revision(&executable), Some(23));
    assert!(Distribution::of(&executable).unwrap().is_none());
    assert_eq!(
        Channel::desktop(&executable).unwrap(),
        Some(Channel::Production)
    );
    std::fs::write(
        host.join(MANIFEST_FILENAME),
        "channel=staging\ntui_revision=23\n",
    )
    .unwrap();
    assert_eq!(
        Channel::desktop(&executable).unwrap(),
        Some(Channel::Staging)
    );

    let mut read = Vec::new();
    for (distributions, manifest) in [
        (&production, "codex_version=0.158.0\ntui_revision=0\n"),
        (
            &staging,
            "codex_version=0.158.0\nchannel=staging\ntui_revision=1\n",
        ),
    ] {
        let bundle = distributions.join("build");
        std::fs::create_dir_all(bundle.join("bin")).unwrap();
        std::fs::write(bundle.join(MANIFEST_FILENAME), manifest).unwrap();
        let distribution = Distribution::of(&bundle.join("bin/codex"))
            .unwrap()
            .unwrap();
        read.push((
            distribution.channel(),
            distribution.tui_revision(),
            distribution.entrypoint(),
        ));
    }
    // A trial build must never adopt production's daemon or reload into it.
    assert_eq!(
        read,
        [
            (
                Channel::Production,
                Some(0),
                production.join("current/bin/codex")
            ),
            (Channel::Staging, Some(1), staging.join("current/bin/codex")),
        ]
    );
    assert_ne!(
        Channel::Staging.daemon_home(root.path()),
        Channel::Production.daemon_home(root.path())
    );
}
