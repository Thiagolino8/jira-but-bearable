use super::install::Format;
use super::*;

fn installation(format: Format, platform: &'static str) -> Installation {
    Installation { target: PathBuf::from("/unused/jbb"), format, platform }
}

fn manifest(version: &str, installation: &Installation) -> String {
    format!("{}  {}\n", "a".repeat(64), installation.asset(&Version::parse(version).unwrap()))
}

#[test]
fn picks_only_a_new_stable_release_for_this_installation() {
    let install = installation(Format::Binaries, "linux_x86_64");
    let current = Version::parse("0.9.0").unwrap();
    for version in ["0.8.0", "0.9.0", "1.0.0-beta.1", "0.9.0+local"] {
        assert!(select(&manifest(version, &install), &install, &current).unwrap().is_none());
    }
    let text = manifest("0.10.0", &installation(Format::Nsis, "windows_x64")) + &manifest("0.10.0", &install);
    assert_eq!(select(&text, &install, &current).unwrap().unwrap().version, "0.10.0");
    assert!(select(&manifest("0.10.0", &installation(Format::Deb, "linux_x86_64")), &install, &current).unwrap().is_none());
}

#[test]
fn rejects_ambiguous_checksums_and_unsafe_names() {
    let install = installation(Format::Binaries, "linux_x86_64");
    let current = Version::parse("0.9.0").unwrap();
    let good = manifest("0.10.0", &install);
    assert!(select(&(good.clone() + &good), &install, &current).is_err());
    for text in [good.replace(&"a".repeat(64), "broken"), good.replace("linux_x86_64", "../../evil"), format!("{} extra", good.trim())] {
        assert!(select(&text, &install, &current).unwrap().is_none());
    }
    let binary_marker = good.replace("  jira", " *jira");
    assert!(select(&binary_marker, &install, &current).unwrap().is_some());
}

#[test]
fn uses_existing_release_names_for_every_platform_and_format() {
    for (format, platform, suffix) in [
        (Format::Binaries, "linux_x86_64", ".tar.gz"),
        (Format::AppImage, "linux_x86_64", ".AppImage"),
        (Format::Deb, "linux_x86_64", ".deb"),
        (Format::Rpm, "linux_x86_64", ".rpm"),
        (Format::MacApp, "macos_arm64", ".app.zip"),
        (Format::Binaries, "macos_arm64", ".tar.gz"),
        (Format::Binaries, "windows_x64", ".zip"),
        (Format::Nsis, "windows_x64", "-setup.exe"),
        (Format::Msi, "windows_x64", ".msi"),
    ] {
        assert_eq!(installation(format, platform).asset(&Version::parse("1.2.3").unwrap()), format!("jira-but-bearable_1.2.3_{platform}{suffix}"));
    }
}

#[test]
fn refuses_corrupted_or_missing_downloads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("package");
    let hash = format!("{:x}", Sha256::digest(b"complete package"));
    assert!(verify(&path, &hash).is_err());
    fs::write(&path, b"complete package").unwrap();
    verify(&path, &hash).unwrap();
    fs::write(&path, b"partial").unwrap();
    assert!(verify(&path, &hash).is_err());
}

fn cache(dir: &Path) -> Cache {
    Cache { dir: dir.into(), _lock: File::create(dir.join("lock")).unwrap() }
}

#[test]
fn ready_survives_reopening_and_is_reverified_before_install() {
    let dir = tempfile::tempdir().unwrap();
    let install = installation(Format::Binaries, "linux_x86_64");
    let package =
        Package { version: "99.0.0".into(), name: install.asset(&Version::parse("99.0.0").unwrap()), sha256: format!("{:x}", Sha256::digest(b"update")) };
    fs::write(dir.path().join(&package.name), b"update").unwrap();
    fs::write(dir.path().join("ready.json"), serde_json::to_vec(&package).unwrap()).unwrap();
    assert_eq!(cache(dir.path()).ready(&install).unwrap().unwrap().version, "99.0.0");
    fs::write(dir.path().join(&package.name), b"corrupt after download").unwrap();
    assert!(cache(dir.path()).ready(&install).is_err());
    assert!(cache(dir.path()).ready(&installation(Format::AppImage, "linux_x86_64")).is_err());
}

#[test]
fn stale_ready_is_removed_without_reinstalling() {
    let dir = tempfile::tempdir().unwrap();
    let install = installation(Format::Binaries, "linux_x86_64");
    let package = select(&manifest(env!("CARGO_PKG_VERSION"), &install), &install, &Version::parse("0.0.0").unwrap()).unwrap().unwrap();
    fs::write(dir.path().join("ready.json"), serde_json::to_vec(&package).unwrap()).unwrap();
    fs::write(dir.path().join("failed"), "previous failure").unwrap();
    assert!(cache(dir.path()).ready(&install).unwrap().is_none());
    assert!(!dir.path().join("ready.json").exists());
    assert!(!dir.path().join("failed").exists());
}

#[cfg(not(windows))]
fn archive(path: &Path, files: &[(&str, &[u8])]) {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(File::create(path).unwrap(), flate2::Compression::fast()));
    for (name, contents) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, name, *contents).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
}

#[cfg(not(windows))]
#[test]
fn portable_update_replaces_both_binaries_and_keeps_other_files() {
    let dir = tempfile::tempdir().unwrap();
    let install = Installation { target: dir.path().join("jbb"), ..installation(Format::Binaries, "linux_x86_64") };
    fs::write(&install.target, "old app").unwrap();
    fs::write(dir.path().join("jbb-mcp"), "old mcp").unwrap();
    fs::write(dir.path().join("preferences"), "keep").unwrap();
    let package = dir.path().join("release.tar.gz");
    archive(&package, &[("jbb", b"new app"), ("jbb-mcp", b"new mcp"), ("preferences", b"overwrite")]);
    install.install(&package).unwrap();
    assert_eq!(fs::read(&install.target).unwrap(), b"new app");
    assert_eq!(fs::read(dir.path().join("jbb-mcp")).unwrap(), b"new mcp");
    assert_eq!(fs::read(dir.path().join("preferences")).unwrap(), b"keep");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&install.target).unwrap().permissions().mode() & 0o777, 0o755);
    }
}

#[cfg(not(windows))]
#[test]
fn incomplete_archive_does_not_touch_installed_files_and_failed_swap_rolls_back_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let install = Installation { target: dir.path().join("jbb"), ..installation(Format::Binaries, "linux_x86_64") };
    fs::write(&install.target, "old app").unwrap();
    fs::write(dir.path().join("jbb-mcp"), "old mcp").unwrap();
    let package = dir.path().join("release.tar.gz");
    archive(&package, &[("jbb", b"new app")]);
    assert!(install.install(&package).is_err());
    assert_eq!(fs::read(&install.target).unwrap(), b"old app");
    assert_eq!(fs::read(dir.path().join("jbb-mcp")).unwrap(), b"old mcp");
    fs::remove_file(&install.target).unwrap();
    fs::create_dir(&install.target).unwrap(); // force the app's final rename to fail
    archive(&package, &[("jbb", b"new app"), ("jbb-mcp", b"new mcp")]);
    assert!(install.install(&package).is_err());
    assert_eq!(fs::read(dir.path().join("jbb-mcp")).unwrap(), b"old mcp");
}

#[test]
fn restart_guard_covers_comments_drafts_and_editors() {
    let mut app = crate::state::App::new(crate::engine::Engine::idle());
    assert!(!app.update_has_work());
    app.composer = rune::TextEdit::new("unsent comment");
    assert!(app.update_has_work());
    app.composer = rune::TextEdit::new("");
    app.drafts.insert("PAG-1".into(), "draft elsewhere".into());
    assert!(app.update_has_work());
    app.drafts.clear();
    app.sending.insert("PAG-1".into(), ("1".into(), "in flight".into()));
    assert!(app.update_has_work());
    app.sending.clear();
    app.open_capture();
    assert!(app.update_has_work());
}

#[test]
fn update_button_defers_to_the_normal_close_guard_without_dropping_drafts() {
    let mut app = crate::state::App::new(crate::engine::Engine::idle());
    app.updater.status = Status::Ready("99.0.0".into());
    app.composer = rune::TextEdit::new("unfinished comment");
    app.restart_for_update(&mut rune::Tx::default());
    assert!(!app.closing && !app.restarting);
    assert_eq!(app.composer.text, "unfinished comment");
    app.composer = rune::TextEdit::new("");
    app.restart_for_update(&mut rune::Tx::default());
    assert!(app.closing && app.restarting);
    // Starting the restart does not close the process: shell::poll must still settle writes.
    assert!(!RESTART.load(Ordering::Relaxed));
}

#[test]
fn installer_failure_does_not_close_the_window_and_success_still_protects_drafts() {
    let mut app = crate::state::App::new(crate::engine::Engine::idle());
    let result = |s: &mut crate::state::App, status| {
        let (sender, receiver) = mpsc::channel();
        sender.send(status).unwrap();
        s.updater.receiver = Some(receiver);
        s.updater.status = Status::Installing;
        crate::shell::poll(s, 0.0, &mut rune::Tx::default());
    };
    result(&mut app, Status::InstallFailed("A autorização foi cancelada.".into()));
    assert!(!app.restarting && !app.closing);
    assert!(matches!(app.updater.status, Status::InstallFailed(_)));
    app.composer = rune::TextEdit::new("comentário digitado durante a instalação");
    result(&mut app, Status::Installed);
    assert!(!app.restarting && !app.closing);
    assert_eq!(app.updater.status, Status::Installed);
    app.composer = rune::TextEdit::new("");
    app.restart_for_update(&mut rune::Tx::default());
    assert!(app.closing && app.restarting);
}

#[cfg(target_os = "linux")]
#[test]
fn changed_package_is_rejected_after_authorization() {
    let status = std::process::Command::new("/bin/sh")
        .args(["-c", include_str!("install-system.sh"), "jbb-update", "deb", &"0".repeat(64)])
        .stdin(std::process::Stdio::null()).status().unwrap();
    assert_eq!(status.code(), Some(65));
}
