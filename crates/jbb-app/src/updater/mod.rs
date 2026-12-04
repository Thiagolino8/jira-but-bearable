//! Release updates are downloaded off the UI thread. Only a complete, verified package is
//! marked ready; startup installs it before opening the window. No Jira credentials are used.
mod install;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

use fs2::FileExt;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use install::Installation;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const RELEASES: &str = "https://github.com/Thiagolino8/jira-but-bearable/releases";
const MAX_PACKAGE: u64 = 1024 * 1024 * 1024;
const INTERVAL: f64 = 60.0 * 60.0;
static RESTART: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Disabled,
    Idle,
    Checking,
    Downloading,
    Ready(String),
    /// Um pacote do sistema já aguardava instalação ao abrir esta janela.
    Pending(String),
    Installing,
    InstallFailed(String),
    Installed,
    Failed(String),
}

#[derive(Default)]
pub struct Updater {
    pub status: Status,
    receiver: Option<mpsc::Receiver<Status>>,
    waker: Option<rune::Waker>,
    next_check: f64,
    pub first_frame: Cell<bool>,
}

impl Updater {
    pub fn start(&mut self, waker: rune::Waker) {
        if enabled() {
            self.waker = Some(waker);
            self.check_release(true);
        }
    }

    pub fn check(&mut self) {
        self.check_release(false);
    }

    fn check_release(&mut self, startup: bool) {
        self.work(Status::Checking, move |emit| check(emit, startup));
    }

    pub fn install(&mut self) {
        self.work(Status::Installing, |_| {
            Ok(install_pending().unwrap_or_else(|error| Status::InstallFailed(error.to_string())))
        });
    }

    fn work(&mut self, status: Status, job: impl FnOnce(&dyn Fn(Status)) -> Result<Status> + Send + 'static) {
        let Some(waker) = self.waker.clone() else { return };
        if self.receiver.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        self.status = status;
        self.receiver = Some(receiver);
        let job = std::thread::Builder::new().name("jbb-update".into()).spawn(move || {
            let emit = |status| {
                let _ = sender.send(status);
                waker();
            };
            emit(job(&emit).unwrap_or_else(|error| Status::Failed(error.to_string())));
        });
        if let Err(error) = job {
            self.receiver = None;
            self.status = Status::Failed(error.to_string());
        }
    }

    pub fn poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let mut changed = false;
        if let Some(receiver) = &self.receiver {
            while let Ok(status) = receiver.try_recv() {
                self.status = status;
                changed = true;
            }
        }
        if changed && !matches!(self.status, Status::Checking | Status::Downloading | Status::Installing) {
            self.receiver = None;
            self.next_check = now + INTERVAL;
        }
        if self.waker.is_some() && matches!(self.status, Status::Idle | Status::Failed(_)) {
            if now >= self.next_check {
                self.next_check = now + INTERVAL;
                self.check();
                changed = true;
            } else {
                tx.wake_at(self.next_check);
            }
        }
        changed
    }
}

fn enabled() -> bool {
    !cfg!(debug_assertions) && std::env::var_os("JBB_DISABLE_UPDATES").is_none() && !std::env::args().any(|arg| matches!(arg.as_str(), "--scene" | "--snap"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Package {
    version: String,
    name: String,
    sha256: String,
}

impl Package {
    fn validate(&self, installation: &Installation) -> Result<Version> {
        let version = Version::parse(&self.version)?;
        if !version.pre.is_empty()
            || !version.build.is_empty()
            || self.name != installation.asset(&version)
            || self.sha256.len() != 64
            || !self.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Pacote de atualização inválido.".into());
        }
        Ok(version)
    }
}

/// The release's checksum manifest pins the version as well as the download. `latest` may
/// change while downloading; the package URL always uses the pinned tag instead.
fn select(manifest: &str, installation: &Installation, current: &Version) -> Result<Option<Package>> {
    let mut found = None;
    for line in manifest.lines() {
        let mut fields = line.split_whitespace();
        let (Some(hash), Some(name)) = (fields.next(), fields.next()) else { continue };
        let name = name.trim_start_matches('*');
        let Some(version) = name.strip_prefix("jira-but-bearable_").and_then(|s| s.split('_').next()) else { continue };
        let package = Package { version: version.into(), name: name.into(), sha256: hash.into() };
        let Ok(version) = package.validate(installation) else { continue };
        if fields.next().is_none() && version > *current {
            if found.is_some() {
                return Err("O manifesto contém mais de uma atualização para esta instalação.".into());
            }
            found = Some(package);
        }
    }
    Ok(found)
}

struct Cache {
    dir: PathBuf,
    _lock: File,
}

impl Cache {
    fn open(installation: &Installation) -> Result<Self> {
        let id = format!("{:x}", Sha256::digest(installation.target.as_os_str().as_encoded_bytes()));
        let dir = jbb_core::config::private_dir(&jbb_core::config::cache_dir()?.join("updates").join(id))?;
        let lock = File::options().create(true).truncate(false).write(true).open(dir.join("lock"))?;
        FileExt::try_lock_exclusive(&lock).map_err(|_| "Outra janela está cuidando da atualização.")?;
        Ok(Self { dir, _lock: lock })
    }

    fn ready(&self, installation: &Installation) -> Result<Option<Package>> {
        let path = self.dir.join("ready.json");
        if !path.exists() {
            return Ok(None);
        }
        let package: Package = serde_json::from_reader(File::open(path)?.take(16 * 1024))?;
        let version = package.validate(installation)?;
        if version <= Version::parse(env!("CARGO_PKG_VERSION"))? {
            self.clear(&package)?;
            return Ok(None);
        }
        verify(&self.dir.join(&package.name), &package.sha256)?;
        Ok(Some(package))
    }

    fn clear(&self, package: &Package) -> Result<()> {
        fs::remove_file(self.dir.join("ready.json"))?;
        let _ = fs::remove_file(self.dir.join(&package.name));
        let _ = fs::remove_file(self.dir.join("failed"));
        Ok(())
    }
}

fn verify(path: &Path, expected: &str) -> Result<()> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let size = file.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        hash.update(&buffer[..size]);
    }
    if format!("{:x}", hash.finalize()) != expected.to_ascii_lowercase() {
        return Err("O SHA-256 da atualização não confere. Tente baixar novamente.".into());
    }
    Ok(())
}

fn check(emit: &dyn Fn(Status), startup: bool) -> Result<Status> {
    let installation = Installation::detect()?;
    let cache = Cache::open(&installation)?;
    match cache.ready(&installation) {
        Ok(Some(package)) => {
            if installation.system_package() {
                match fs::read_to_string(cache.dir.join("failed")) {
                    Ok(error) => return Ok(Status::InstallFailed(error)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
                if startup { return Ok(Status::Pending(package.version)) }
            }
            return Ok(Status::Ready(package.version));
        }
        Ok(None) => {}
        Err(_) => {
            // Interrupted/corrupt cache: download again, never install it.
            let _ = fs::remove_file(cache.dir.join("ready.json"));
        }
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(600)))
        .timeout_connect(Some(Duration::from_secs(10)))
        .https_only(true)
        .user_agent(concat!("jira-but-bearable/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let manifest = agent.get(format!("{RELEASES}/latest/download/SHA256SUMS.txt")).call()?.body_mut().with_config().limit(1024 * 1024).read_to_string()?;
    let Some(package) = select(&manifest, &installation, &Version::parse(env!("CARGO_PKG_VERSION"))?)? else {
        return Ok(Status::Idle);
    };
    emit(Status::Downloading);
    let mut temporary = tempfile::NamedTempFile::new_in(&cache.dir)?;
    let mut response = agent.get(format!("{RELEASES}/download/v{}/{}", package.version, package.name)).call()?;
    let size = std::io::copy(&mut response.body_mut().as_reader().take(MAX_PACKAGE + 1), &mut temporary)?;
    if size > MAX_PACKAGE {
        return Err("A atualização excede o tamanho permitido.".into());
    }
    temporary.as_file().sync_all()?;
    verify(temporary.path(), &package.sha256)?;
    temporary.persist(cache.dir.join(&package.name))?;
    let mut ready = tempfile::NamedTempFile::new_in(&cache.dir)?;
    serde_json::to_writer(&mut ready, &package)?;
    ready.as_file().sync_all()?;
    ready.persist(cache.dir.join("ready.json"))?;
    Ok(Status::Ready(package.version))
}

pub fn system_installation() -> bool {
    Installation::detect().is_ok_and(|i| i.system_package())
}

fn install_pending() -> Result<Status> {
    let installation = Installation::detect()?;
    let cache = Cache::open(&installation)?;
    let package = cache.ready(&installation)?.ok_or("O pacote saiu do cache. Verifique novamente.")?;
    if !installation.system_package() { return Err("Formato de pacote inesperado.".into()) }
    // Em caso de interrupção, a próxima abertura aguarda uma tentativa explícita.
    let failed = cache.dir.join("failed");
    fs::write(&failed, "A instalação anterior foi interrompida.")?;
    if let Err(error) = installation.install_system(&cache.dir.join(&package.name), &package.sha256) {
        fs::write(failed, error.to_string())?;
        return Err(error);
    }
    // A nova versão também descarta um marcador obsoleto ao iniciar.
    let _ = cache.clear(&package);
    Ok(Status::Installed)
}

/// Returns true if a new process was launched. A failed installation leaves this version
/// usable and records the error for the UI. It is retried only after an explicit button click.
pub fn startup() -> bool {
    if !enabled() || std::env::var_os("JBB_SKIP_UPDATE_ONCE").is_some() {
        return false;
    }
    let result = (|| -> Result<bool> {
        let installation = Installation::detect()?;
        if installation.system_package() { return Ok(false) }
        let cache = Cache::open(&installation)?;
        if cache.dir.join("failed").exists() && std::env::var_os("JBB_UPDATE_RETRY").is_none() {
            return Ok(false);
        }
        let Some(package) = cache.ready(&installation)? else { return Ok(false) };
        #[cfg(windows)]
        if matches!(installation.format, install::Format::Nsis | install::Format::Msi) {
            // The installer must run after this process releases its executable. The helper
            // is this same app copied into the private cache, with no window or Jira engine.
            let helper = cache.dir.join("installer-helper.exe");
            fs::copy(std::env::current_exe()?, &helper)?;
            std::process::Command::new(helper).arg("--jbb-install-update").arg(&installation.target).arg(std::process::id().to_string()).spawn()?;
            return Ok(true);
        }
        match installation.install(&cache.dir.join(&package.name)) {
            Ok(()) => {
                // Start the installed version even if clearing an obsolete cache fails.
                let _ = cache.clear(&package);
                drop(cache);
                installation.launch()?;
                Ok(true)
            }
            Err(error) => {
                fs::write(cache.dir.join("failed"), error.to_string())?;
                Ok(false)
            }
        }
    })();
    result.unwrap_or(false)
}

pub fn previous_error() -> Option<String> {
    if !enabled() {
        return None;
    }
    let installation = Installation::detect().ok()?;
    if installation.system_package() { return None }
    let cache = Cache::open(&installation).ok()?;
    let mut text = String::new();
    File::open(cache.dir.join("failed")).ok()?.take(8192).read_to_string(&mut text).ok()?;
    Some(format!("Não foi possível instalar a atualização: {text}. Você pode tentar novamente pelo botão Atualizar."))
}

/// Only called after the normal close guard has accepted the restart.
pub fn commit_restart() {
    RESTART.store(true, Ordering::Relaxed);
}

pub fn after_window() {
    if RESTART.load(Ordering::Relaxed) {
        // The child installs the pending package before opening its window. No credentials
        // or command-line keys are forwarded; an old IPC listener must not swallow the restart.
        if let Err(error) = Installation::detect().and_then(|i| i.launch_with_retry(true)) {
            eprintln!("Não foi possível reiniciar: {error}");
        }
    }
}

#[cfg(not(windows))]
pub fn helper() -> bool {
    false
}

#[cfg(windows)]
pub fn helper() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--jbb-install-update")) {
        return false;
    }
    let target = args.next().map(PathBuf::from);
    let result = (|| -> Result<()> {
        let target = target.clone().ok_or("Sem destino")?;
        let pid: u32 = args.next().ok_or("Sem processo")?.to_str().ok_or("Processo inválido")?.parse()?;
        let wait = install::powershell().args(["-Command",
            "Wait-Process -Id $env:JBB_PARENT_PID -Timeout 120 -ErrorAction SilentlyContinue; if (Get-Process -Id $env:JBB_PARENT_PID -ErrorAction SilentlyContinue) { exit 1 }"])
            .env("JBB_PARENT_PID", pid.to_string()).status()?;
        if !wait.success() {
            return Err("O app anterior não encerrou.".into());
        }
        let installation = Installation::at(target)?;
        let cache = Cache::open(&installation)?;
        if let Some(package) = cache.ready(&installation)? {
            match installation.install(&cache.dir.join(&package.name)) {
                Ok(()) => {
                    let _ = cache.clear(&package);
                }
                Err(error) => {
                    fs::write(cache.dir.join("failed"), error.to_string())?;
                }
            }
        }
        drop(cache);
        installation.launch()?;
        Ok(())
    })();
    if let Err(error) = result {
        eprintln!("Não foi possível instalar a atualização: {error}");
        if let Some(target) = target {
            if let Ok(installation) = Installation::at(target.clone())
                && let Ok(cache) = Cache::open(&installation)
            {
                let _ = fs::write(cache.dir.join("failed"), error.to_string());
            }
            // Even if the cache itself failed, bring the app back without an install loop.
            let _ = std::process::Command::new(target).env("JBB_SKIP_UPDATE_ONCE", "1").env_remove("JBB_UPDATE_RETRY").spawn();
        }
    }
    true
}
