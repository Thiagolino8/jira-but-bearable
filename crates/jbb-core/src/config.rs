//! Where the Jira site and credentials live: `JIRA_SITE`, `JIRA_EMAIL` and `JIRA_API_TOKEN` in the
//! environment win; otherwise `<config dir>/jira-but-bearable/config.json`, readable only by its
//! owner. The app and the MCP server read the same file, so signing in once covers both.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    /// `acme`, `acme.atlassian.net` or a full URL; see [`Config::base_url`].
    pub site: String,
    pub email: String,
    pub token: String,
    /// The Jira account these credentials belong to, as `/myself` answered for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<Account>,
}

/// An account id and the credentials it was confirmed for: edit the site, e-mail or token and
/// it no longer counts.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Account {
    id: String,
    #[serde(rename = "for")]
    credentials: String,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config").field("site", &self.site).field("email", &self.email).field("token", &"<redigido>").field("account_id", &self.account_id()).finish()
    }
}

/// Hosts the token may be sent to without asking: Atlassian Cloud's own domains.
const CLOUD_SUFFIXES: [&str; 3] = [".atlassian.net", ".jira.com", ".jira-dev.com"];
/// Set to a host (e.g. `jira.empresa.com`) to allow a site outside Atlassian Cloud's domains.
pub const CUSTOM_SITE_ENV: &str = "JBB_CUSTOM_SITE";

fn no_home() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "sem pasta de configuração do usuário (HOME não definido?)")
}

pub fn dir() -> io::Result<PathBuf> {
    Ok(dirs::config_dir().ok_or_else(no_home)?.join("jira-but-bearable"))
}

pub fn cache_dir() -> io::Result<PathBuf> {
    Ok(dirs::cache_dir().ok_or_else(no_home)?.join("jira-but-bearable"))
}

/// Where what can't be rebuilt from Jira lives (see [`crate::state_db`]).
pub fn data_dir() -> io::Result<PathBuf> {
    Ok(dirs::data_dir().ok_or_else(no_home)?.join("jira-but-bearable"))
}

/// Fails unless the file or folder behind `meta` belongs to the user running this process.
#[cfg(unix)]
fn owned(meta: &std::fs::Metadata, path: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    if meta.uid() == rustix::process::geteuid().as_raw() {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{} pertence a outro usuário", path.display())))
    }
}

/// Checks that `dir` is a real folder (not a link), ours, and closes it to everyone else.
pub(crate) fn check_dir(dir: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} não é uma pasta", dir.display())));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        owned(&meta, dir)?;
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// Creates `dir` if needed and makes sure it's a real directory only its owner can enter. Fails
/// for a symlink, or for a folder that belongs to someone else. Gives back the folder's path with
/// no link left in it, for openers that refuse links on the way (SQLite's `NOFOLLOW`).
///
/// On Unix, the base it lies under (the XDG folder for config, cache, data or runtime files, or
/// else its parent) is the user's, links included. Every folder below the base is created and
/// checked through a descriptor of the one above, without following a link, so a link anywhere
/// below the base is refused before anything is created or changed behind it.
pub fn private_dir(dir: &Path) -> io::Result<PathBuf> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags};
        use std::os::unix::fs::PermissionsExt;
        let base = xdg_base(dir, false).or_else(|| dir.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf));
        if let Some(base) = base {
            std::fs::create_dir_all(&base)?;
            let not_dir = |p: &Path| io::Error::new(io::ErrorKind::InvalidInput, format!("{} não é uma pasta", p.display()));
            let mut at = std::fs::File::from(rustix::fs::open(&base, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?);
            let mut path = std::fs::canonicalize(&base)?;
            for part in dir.strip_prefix(&base).map_err(|_| not_dir(dir))?.components() {
                let std::path::Component::Normal(name) = part else { return Err(not_dir(dir)) };
                path.push(name);
                match rustix::fs::mkdirat(&at, name, Mode::RWXU) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(e) => return Err(e.into()),
                }
                at = match rustix::fs::openat(&at, name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()) {
                    Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => return Err(not_dir(&path)),
                    other => std::fs::File::from(other?),
                };
                let meta = at.metadata()?;
                owned(&meta, &path)?;
                if meta.permissions().mode() & 0o077 != 0 {
                    at.set_permissions(std::fs::Permissions::from_mode(0o700))?;
                }
            }
            return Ok(path);
        }
    }
    std::fs::create_dir_all(dir)?;
    check_dir(dir)?;
    Ok(dir.to_path_buf())
}


/// The most specific XDG folder (config, cache, data or runtime files) `path` lies under, or is
/// when `or_is`: the user's, links included.
#[cfg(unix)]
fn xdg_base(path: &Path, or_is: bool) -> Option<PathBuf> {
    let bases = [dirs::config_dir(), dirs::cache_dir(), dirs::data_dir(), dirs::runtime_dir()];
    bases.into_iter().flatten().filter(|b| path.starts_with(b) && (or_is || path != b.as_path())).max_by_key(|b| b.components().count())
}

/// Reads a regular file of ours without following a link, waiting on a FIFO, or changing anything
/// about it (for files another program owns the layout of: an older cache). On Unix the folders
/// below the XDG base it lies in (or, outside them, its own folder) are opened one from the other
/// without following a link and must be ours, as the file.
pub(crate) fn read_owned(path: &Path) -> io::Result<Vec<u8>> {
    use std::io::Read;
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags};
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, format!("{} não é um arquivo comum", path.display()));
        let (Some(dir), Some(name)) = (path.parent().filter(|p| !p.as_os_str().is_empty()), path.file_name()) else { return Err(invalid()) };
        let base = xdg_base(dir, true).unwrap_or_else(|| dir.to_path_buf());
        let mut at = std::fs::File::from(rustix::fs::open(&base, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?);
        let mut walked = base.clone();
        for part in dir.strip_prefix(&base).map_err(|_| invalid())?.components() {
            let std::path::Component::Normal(folder) = part else { return Err(invalid()) };
            walked.push(folder);
            at = match rustix::fs::openat(&at, folder, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty()) {
                Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} não é uma pasta", walked.display()))),
                other => std::fs::File::from(other?),
            };
            owned(&at.metadata()?, &walked)?;
        }
        let mut f = std::fs::File::from(rustix::fs::openat(&at, name, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?);
        let meta = f.metadata()?;
        if !meta.is_file() {
            return Err(invalid());
        }
        owned(&meta, path)?;
        let mut raw = Vec::new();
        f.read_to_end(&mut raw)?;
        Ok(raw)
    }
    #[cfg(not(unix))]
    {
        let mut f = std::fs::File::open(path)?;
        if !f.metadata()?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} não é um arquivo comum", path.display())));
        }
        let mut raw = Vec::new();
        f.read_to_end(&mut raw)?;
        Ok(raw)
    }
}

/// Makes an existing file owner-only. Fails for a symlink or a file that isn't ours.
pub fn private_file(path: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} não é um arquivo comum", path.display())));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        owned(&meta, path)?;
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

/// Reads a file of ours without following a link at its name or waiting on a FIFO, closing it to
/// others first. The checks run on the open file itself, so the path can't be swapped between
/// check and read.
pub fn read_private(path: &Path) -> io::Result<String> {
    use std::io::Read;
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    // Non-blocking open: a FIFO planted at the name fails the check below instead of hanging.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32);
    let mut f = open.open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} não é um arquivo comum", path.display())));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        owned(&meta, path)?;
        if meta.permissions().mode() & 0o077 != 0 {
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
    }
    let mut raw = String::new();
    f.read_to_string(&mut raw)?;
    Ok(raw)
}

/// Reads file `rel` below folder `base`, as [`read_private`] does, each folder on the way (`base`
/// included) a real one of ours, closed to others. On Unix each one is opened from the one before
/// without following a link and checked on the open descriptor, so no folder can be swapped
/// between check and read.
pub fn read_private_below(base: &Path, rel: &[&str]) -> io::Result<String> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags};
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;
        let (name, folders) = rel.split_last().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "caminho vazio"))?;
        let at_dir = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let check = |f: &std::fs::File, path: &Path, dir: bool| -> io::Result<()> {
            let meta = f.metadata()?;
            if meta.is_dir() != dir || !(dir || meta.is_file()) {
                let what = if dir { "uma pasta" } else { "um arquivo comum" };
                return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} não é {what}", path.display())));
            }
            owned(&meta, path)?;
            let mode = if dir { 0o700 } else { 0o600 };
            if meta.permissions().mode() & 0o077 != 0 {
                f.set_permissions(std::fs::Permissions::from_mode(mode))?;
            }
            Ok(())
        };
        let mut path = base.to_path_buf();
        let mut dir = std::fs::File::from(rustix::fs::open(base, at_dir, Mode::empty())?);
        check(&dir, &path, true)?;
        for folder in folders {
            path.push(folder);
            dir = std::fs::File::from(rustix::fs::openat(&dir, *folder, at_dir, Mode::empty())?);
            check(&dir, &path, true)?;
        }
        path.push(name);
        // Non-blocking: a FIFO planted at the name fails the check instead of hanging.
        let mut f = std::fs::File::from(rustix::fs::openat(&dir, *name, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?);
        check(&f, &path, false)?;
        let mut raw = String::new();
        f.read_to_string(&mut raw)?;
        Ok(raw)
    }
    #[cfg(not(unix))]
    {
        let mut path = base.to_path_buf();
        check_dir(&path)?;
        for part in rel.iter().take(rel.len().saturating_sub(1)) {
            path.push(part);
            check_dir(&path)?;
        }
        rel.last().into_iter().for_each(|n| path.push(n));
        read_private(&path)
    }
}

/// Writes `body` to `path` owner-only (0600 on Unix), through a fresh temporary file in the same
/// folder renamed over the old one, so a crash or a second process never leaves half a file.
pub fn write_private(path: &Path, body: &[u8]) -> io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} não é um caminho de arquivo", path.display())));
    };
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let tmp = dir.join(format!(".{name}.{}.{nonce}.tmp", std::process::id()));
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true); // never follows or reuses an existing path
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let written = (|| {
        use std::io::Write;
        let mut f = open.open(&tmp)?;
        f.write_all(body)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Takes an exclusive lock on `path` (an owner-only file of ours, created if missing), held until
/// the returned file is dropped. Serializes read-modify-write of a shared file between processes.
pub fn lock_private(path: &Path) -> io::Result<std::fs::File> {
    let mut open = std::fs::OpenOptions::new();
    open.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let f = open.open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} não é um arquivo comum", path.display())));
    }
    #[cfg(unix)]
    {
        owned(&meta, path)?;
        rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive)?;
    }
    Ok(f)
}

impl Config {
    pub fn new(site: String, email: String, token: String) -> Self {
        Self { site, email, token, account: None }
    }

    /// The account these exact credentials were confirmed for; `None` until Jira confirms it.
    /// Names the cache, so another account never reads this one's cards.
    pub fn account_id(&self) -> Option<&str> {
        self.account.as_ref().filter(|a| a.credentials == self.credentials()).map(|a| a.id.as_str())
    }

    /// These credentials, confirmed by Jira to belong to `account_id`.
    pub fn with_account(self, account_id: String) -> Self {
        let credentials = self.credentials();
        Self { account: Some(Account { id: account_id, credentials }), ..self }
    }

    /// A fingerprint of site, e-mail and token, binding the confirmed account to them.
    fn credentials(&self) -> String {
        let all = format!("{}\n{}\n{}", self.host(), self.email.trim().to_lowercase(), self.token.trim());
        let hash = all.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        format!("{hash:016x}")
    }

    pub fn path() -> io::Result<PathBuf> {
        Ok(dir()?.join("config.json"))
    }

    /// The environment's credentials when all three are set, else the saved file's.
    pub fn load() -> Option<Self> {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        if let (Some(site), Some(email), Some(token)) = (env("JIRA_SITE"), env("JIRA_EMAIL"), env("JIRA_API_TOKEN")) {
            return Some(Self::new(site, email, token));
        }
        check_dir(&dir().ok()?).ok()?;
        let raw = read_private(&Self::path().ok()?).ok()?;
        serde_json::from_str::<Self>(&raw).ok().filter(Self::is_complete)
    }

    pub fn is_complete(&self) -> bool {
        !self.site.trim().is_empty() && !self.email.trim().is_empty() && !self.token.trim().is_empty()
    }

    /// Writes the file owner-only (0600 in a 0700 folder on Unix), through a fresh temporary file
    /// renamed over the old one, so a crash or a second process never leaves half a file.
    pub fn save(&self) -> io::Result<()> {
        private_dir(&dir()?)?;
        let body = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        write_private(&Self::path()?, &body)
    }

    pub fn forget() -> io::Result<()> {
        match std::fs::remove_file(Self::path()?) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    fn host(&self) -> String {
        let s = self.site.trim().trim_end_matches('/');
        let s = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")).unwrap_or(s);
        let host = s.split(['/', '?', '#']).next().unwrap_or(s).to_ascii_lowercase();
        if host.contains('.') { host } else { format!("{host}.atlassian.net") }
    }

    /// `https://acme.atlassian.net` from `acme`, `acme.atlassian.net` or a pasted URL.
    pub fn base_url(&self) -> String {
        format!("https://{}", self.host())
    }

    /// Whether the token may go to this site: an Atlassian Cloud domain, or the one host named in
    /// `JBB_CUSTOM_SITE`. Checked before any request carries the credentials.
    pub fn check_site(&self) -> Result<(), String> {
        self.check_site_with_override(std::env::var(CUSTOM_SITE_ENV).ok().as_deref())
    }

    fn check_site_with_override(&self, custom_site: Option<&str>) -> Result<(), String> {
        let host = self.host();
        let label_ok = |l: &str| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if host.contains('@') || !host.split('.').all(label_ok) {
            return Err(format!("“{}” não parece um endereço de site válido.", self.site.trim()));
        }
        let custom = custom_site.is_some_and(|v| v.trim().eq_ignore_ascii_case(&host));
        if custom || CLOUD_SUFFIXES.iter().any(|s| host.ends_with(s) && host.len() > s.len()) {
            Ok(())
        } else {
            Err(format!("{host} não é um site do Jira Cloud. Para usar mesmo assim, defina {CUSTOM_SITE_ENV}={host}."))
        }
    }

    /// A file name for this site and account. Each character maps to its own spelling, so two
    /// different sites or accounts never share a name (and so never share a cache).
    pub fn cache_slug(&self, account_id: &str) -> String {
        let escape = |s: &str| -> String {
            s.chars()
                .map(|c| match c {
                    'a'..='z' | '0'..='9' | '-' => c.to_string(),
                    '.' => "_".to_owned(),
                    c => format!("~{:06x}", u32::from(c)),
                })
                .collect()
        };
        format!("{}+{}", escape(&self.host()), escape(account_id))
    }

    pub fn browse_url(&self, key: &str) -> String {
        format!("{}/browse/{key}", self.base_url())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(s: &str) -> Config {
        Config { site: s.into(), email: "a@b.c".into(), ..Default::default() }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_below_is_read_only_through_real_folders_of_ours() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        for acct in ["a", "b"] {
            private_dir(&base.join(acct)).unwrap();
            std::fs::write(base.join(acct).join("s.toml"), acct).unwrap();
        }
        std::fs::set_permissions(base.join("a").join("s.toml"), std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(read_private_below(base, &["a", "s.toml"]).unwrap(), "a");
        assert_eq!(std::fs::metadata(base.join("a").join("s.toml")).unwrap().permissions().mode() & 0o777, 0o600);
        // An account folder that's a link to another's isn't followed.
        std::os::unix::fs::symlink(base.join("b"), base.join("c")).unwrap();
        assert!(read_private_below(base, &["c", "s.toml"]).is_err());
        assert_eq!(std::fs::read_to_string(base.join("b/s.toml")).unwrap(), "b");
        assert_eq!(read_private_below(base, &["d", "s.toml"]).map_err(|e| e.kind()), Err(io::ErrorKind::NotFound));
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_owner_only_replaced_whole_and_lockable() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let path = dir.join("x.json");
        write_private(&path, b"um").expect("first write");
        write_private(&path, b"dois").expect("second write");
        assert_eq!(read_private(&path).expect("reads"), "dois");
        assert_eq!(std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777, 0o600);
        let lock = lock_private(&dir.join(".x.lock")).expect("locks");
        assert_eq!(lock.metadata().expect("meta").permissions().mode() & 0o777, 0o600);
        drop(lock);
        let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, [".x.lock", "x.json"]);
    }

    #[test]
    fn normalises_sites() {
        for input in ["acme", "acme.atlassian.net", "https://ACME.atlassian.net/jira/software/projects"] {
            assert_eq!(site(input).base_url(), "https://acme.atlassian.net", "{input}");
        }
    }

    #[test]
    fn only_cloud_sites_get_the_token() {
        for input in ["acme", "https://acme.atlassian.net/browse/X-1", "acme.jira.com", "acme.jira-dev.com"] {
            assert_eq!(site(input).check_site_with_override(None), Ok(()), "{input}");
        }
        for host in ["acme.atlassian.net.evil.com", "evil.com"] {
            assert_eq!(
                site(host).check_site_with_override(Some("other.example.com")),
                Err(format!("{host} não é um site do Jira Cloud. Para usar mesmo assim, defina JBB_CUSTOM_SITE={host}."))
            );
        }
        for host in ["user@evil.com", ".atlassian.net"] {
            assert_eq!(site(host).check_site_with_override(Some(host)), Err(format!("“{host}” não parece um endereço de site válido.")));
        }
        assert_eq!(site("jira.example.com").check_site_with_override(Some(" JIRA.EXAMPLE.COM ")), Ok(()));
    }

    #[test]
    fn sites_and_accounts_never_share_a_cache() {
        assert_ne!(site("a-b").cache_slug("x"), site("a.b").cache_slug("x"));
        assert_ne!(site("acme").cache_slug("557058:Ab"), site("acme").cache_slug("557058:ab"));
        assert_ne!(site("acme").cache_slug("a+b"), site("acme+a").cache_slug("b"));
        assert_eq!(site("acme").cache_slug("x"), site("https://ACME.atlassian.net/").cache_slug("x"));
    }

    #[test]
    fn the_account_belongs_to_the_credentials_it_was_confirmed_for() {
        let cfg = Config::new("acme".into(), "a@x.com".into(), "t1".into()).with_account("id-1".into());
        assert_eq!(cfg.account_id(), Some("id-1"));
        for edited in [
            Config { token: "t2".into(), ..cfg.clone() },
            Config { email: "b@x.com".into(), ..cfg.clone() },
            Config { site: "other".into(), ..cfg.clone() },
        ] {
            assert_eq!(edited.account_id(), None, "edited credentials have to be confirmed again");
        }
        let back: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(back.account_id(), Some("id-1"));
    }
}
