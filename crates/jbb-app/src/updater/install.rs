//! Keep package-managed installs in their package manager; portable installs replace files
//! beside the originals, so an update never changes the user's installation location.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::Result;
use semver::Version;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // All release formats, including those detected only on another OS.
pub(super) enum Format {
    Binaries,
    AppImage,
    Deb,
    Rpm,
    MacApp,
    Nsis,
    Msi,
}

#[derive(Clone)]
pub(super) struct Installation {
    pub target: PathBuf,
    pub format: Format,
    pub platform: &'static str,
}

impl Installation {
    pub fn detect() -> Result<Self> {
        // dpkg pode substituir o executável em uso. Guarde o destino antes dessa troca.
        static CURRENT: std::sync::OnceLock<Installation> = std::sync::OnceLock::new();
        if let Some(installation) = CURRENT.get() { return Ok(installation.clone()) }
        let installation = Self::at(std::env::current_exe()?)?;
        Ok(CURRENT.get_or_init(|| installation).clone())
    }

    #[cfg(target_os = "linux")]
    pub(super) fn at(exe: PathBuf) -> Result<Self> {
        if std::env::consts::ARCH != "x86_64" {
            return Err("Sem release para esta arquitetura.".into());
        }
        if let Some(image) = std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_absolute() && p.is_file()) {
            return Ok(Self { target: image, format: Format::AppImage, platform: "linux_x86_64" });
        }
        // Query ownership of this exact executable, not merely which managers are installed.
        let owned = |program: &str, args: &[&str]| Command::new(program).args(args).arg(&exe).output().is_ok_and(|o| o.status.success());
        let format = if owned("dpkg-query", &["-S"]) {
            Format::Deb
        } else if owned("rpm", &["-qf"]) {
            Format::Rpm
        } else {
            Format::Binaries
        };
        Ok(Self { target: exe, format, platform: "linux_x86_64" })
    }

    #[cfg(target_os = "macos")]
    pub(super) fn at(exe: PathBuf) -> Result<Self> {
        if std::env::consts::ARCH != "aarch64" {
            return Err("Sem release para esta arquitetura.".into());
        }
        let bundle = exe
            .parent()
            .filter(|p| p.ends_with("Contents/MacOS"))
            .and_then(Path::parent)
            .and_then(Path::parent)
            .filter(|p| p.extension().is_some_and(|e| e == "app"));
        Ok(Self {
            target: bundle.unwrap_or(&exe).to_path_buf(),
            format: if bundle.is_some() { Format::MacApp } else { Format::Binaries },
            platform: "macos_arm64",
        })
    }

    #[cfg(target_os = "windows")]
    pub(super) fn at(exe: PathBuf) -> Result<Self> {
        if std::env::consts::ARCH != "x86_64" {
            return Err("Sem release para esta arquitetura.".into());
        }
        // MSI and NSIS register uninstall entries. Match the location too: a portable copy
        // must not update a different registered installation. Values travel via env, not code.
        let output = powershell().args(["-Command", r#"
$ErrorActionPreference = 'Stop'
$keys = @('HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*', 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*', 'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*')
foreach ($key in $keys) {
  foreach ($app in (Get-ItemProperty $key -ErrorAction SilentlyContinue)) {
    if ($app.DisplayName -ne 'Jira but bearable') { continue }
    $location = ([string]$app.InstallLocation).TrimEnd('\')
    $icon = ([string]$app.DisplayIcon).Trim('"')
    if ($location -ne $env:JBB_INSTALL_DIR -and -not $icon.StartsWith($env:JBB_INSTALL_DIR + '\', [StringComparison]::OrdinalIgnoreCase)) { continue }
    if ($app.WindowsInstaller -eq 1 -or $app.UninstallString -match 'msiexec') { 'msi' } else { 'nsis' }
    exit 0
  }
}
'portable'
"#]).env("JBB_INSTALL_DIR", exe.parent().ok_or("Sem diretório de instalação")?).output()?;
        if !output.status.success() {
            return Err("Não foi possível identificar o instalador do Windows.".into());
        }
        let format = match String::from_utf8_lossy(&output.stdout).trim() {
            "msi" => Format::Msi,
            "nsis" => Format::Nsis,
            "portable" => Format::Binaries,
            _ => return Err("Formato de instalação do Windows desconhecido.".into()),
        };
        Ok(Self { target: exe, format, platform: "windows_x64" })
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    fn at(_: PathBuf) -> Result<Self> {
        Err("Atualização indisponível neste sistema.".into())
    }

    pub fn system_package(&self) -> bool { matches!(self.format, Format::Deb | Format::Rpm) }

    pub fn asset(&self, version: &Version) -> String {
        let extension = match self.format {
            Format::Binaries if self.platform == "windows_x64" => ".zip",
            Format::Binaries => ".tar.gz",
            Format::AppImage => ".AppImage",
            Format::Deb => ".deb",
            Format::Rpm => ".rpm",
            Format::MacApp => ".app.zip",
            Format::Nsis => "-setup.exe",
            Format::Msi => ".msi",
        };
        format!("jira-but-bearable_{version}_{}{extension}", self.platform)
    }

    pub fn launch(&self) -> Result<()> {
        self.launch_with_retry(false)
    }

    pub fn launch_with_retry(&self, retry: bool) -> Result<()> {
        let exe = if self.format == Format::MacApp { self.target.join("Contents/MacOS/jbb") } else { self.target.clone() };
        let mut command = Command::new(exe);
        command.env_remove("JBB_UPDATE_RETRY");
        command.env_remove("JBB_SKIP_UPDATE_ONCE");
        if retry {
            command.env("JBB_UPDATE_RETRY", "1");
        }
        #[cfg(target_os = "linux")]
        if retry {
            // Já dentro do gancho de saída: preserva o PID e o escopo do desktop.
            use std::os::unix::process::CommandExt;
            return Err(command.exec().into());
        }
        command.spawn()?;
        Ok(())
    }

    pub fn install_system(&self, package: &Path, sha256: &str) -> Result<()> {
        let format = match self.format {
            Format::Deb => "deb",
            Format::Rpm => "rpm",
            _ => return Err("Formato de pacote inesperado.".into()),
        };
        // O autorizador recebe o arquivo já aberto. Depois da autorização, a cópia
        // conferida fica acessível só ao administrador até o gerenciador terminar.
        let status = Command::new("pkexec")
            .args(["/bin/sh", "-c", include_str!("install-system.sh"), "jbb-update", format, sha256])
            .stdin(fs::File::open(package)?)
            .status()?;
        match status.code() {
            Some(0) => Ok(()),
            Some(126) => Err("A autorização foi cancelada. Tente novamente quando quiser instalar.".into()),
            Some(127) => Err("O sistema não autorizou a instalação. Verifique o agente de autenticação da sessão.".into()),
            Some(65) => Err("O SHA-256 do pacote não confere. Verifique a atualização novamente.".into()),
            _ => Err(format!("O gerenciador de pacotes não concluiu a instalação ({status}).").into()),
        }
    }

    pub fn install(&self, package: &Path) -> Result<()> {
        match self.format {
            Format::Binaries => self.binaries(package),
            Format::AppImage => replace_file(package, &self.target),
            Format::Deb | Format::Rpm => Err("A instalação deste pacote precisa da confirmação na janela.".into()),
            Format::MacApp => self.mac_app(package),
            Format::Nsis => {
                let destination = format!("/D={}", self.target.parent().ok_or("Sem diretório de instalação")?.display());
                let mut command = Command::new(package);
                command.arg("/S");
                // NSIS requires /D to be last and unquoted, including paths with spaces.
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    command.raw_arg(destination);
                }
                #[cfg(not(windows))]
                command.arg(destination);
                run(&mut command)
            }
            Format::Msi => run(Command::new("msiexec.exe").arg("/i").arg(package).args(["/passive", "/norestart"])),
        }
    }

    fn binaries(&self, package: &Path) -> Result<()> {
        let parent = self.target.parent().ok_or("Sem diretório de instalação")?;
        // Same filesystem as the target: final renames are atomic. Only the two expected
        // regular files are extracted, so archive paths and symlinks cannot escape staging.
        let stage = tempfile::tempdir_in(parent)?;
        let names = if self.platform == "windows_x64" { ["jbb.exe", "jbb-mcp.exe"] } else { ["jbb", "jbb-mcp"] };
        extract(package, stage.path(), &names)?;
        for name in names {
            if !stage.path().join(name).is_file() {
                return Err(format!("O pacote não contém {name}.").into());
            }
        }
        let companion = parent.join(names[1]);
        let backup = stage.path().join("previous-mcp");
        let had_companion = companion.exists();
        if had_companion {
            fs::copy(&companion, &backup)?;
        }
        replace_file(&stage.path().join(names[1]), &companion)?;
        #[cfg(windows)]
        let result = self_replace::self_replace(stage.path().join(names[0])).map_err(Into::into);
        #[cfg(not(windows))]
        let result = replace_file(&stage.path().join(names[0]), &self.target);
        if result.is_err() {
            if had_companion {
                if let Err(error) = replace_file(&backup, &companion) {
                    let saved = stage.keep();
                    return Err(format!("Falha ao restaurar jbb-mcp: {error}. A cópia anterior está em {}.", saved.display()).into());
                }
            } else {
                fs::remove_file(&companion)?;
            }
        }
        result
    }

    fn mac_app(&self, package: &Path) -> Result<()> {
        let parent = self.target.parent().ok_or("Sem diretório de instalação")?;
        let stage = tempfile::tempdir_in(parent)?;
        run(Command::new("ditto").args(["-x", "-k"]).arg(package).arg(stage.path()))?;
        let new = stage.path().join("Jira but bearable.app");
        for name in ["jbb", "jbb-mcp"] {
            if !new.join("Contents/MacOS").join(name).is_file() {
                return Err(format!("O pacote não contém {name}.").into());
            }
        }
        run(Command::new("codesign").args(["--verify", "--deep", "--strict"]).arg(&new))?;
        let backup = stage.path().join("previous.app");
        fs::rename(&self.target, &backup)?;
        if let Err(error) = fs::rename(new, &self.target) {
            if let Err(restore) = fs::rename(&backup, &self.target) {
                let saved = stage.keep();
                return Err(format!("Falha ao restaurar o app: {restore}. A cópia anterior está em {}.", saved.display()).into());
            }
            return Err(error.into());
        }
        Ok(())
    }
}

fn run(command: &mut Command) -> Result<()> {
    let status = command.status()?;
    // Windows Installer may succeed while asking for a system reboot. Never initiate one.
    if status.success() || status.code() == Some(3010) {
        Ok(())
    } else {
        Err(format!("O instalador terminou com {status}. A versão atual foi mantida quando possível.").into())
    }
}

/// On Unix rename replaces even an executing file without truncating it. On Windows a running
/// MCP may deny replacement: abort the update rather than kill a user's tool session.
fn replace_file(source: &Path, destination: &Path) -> Result<()> {
    let parent = destination.parent().ok_or("Sem diretório de destino")?;
    let stage = tempfile::NamedTempFile::new_in(parent)?;
    fs::copy(source, stage.path())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(stage.path(), fs::Permissions::from_mode(0o755))?;
    }
    stage.as_file().sync_all()?;
    stage.persist(destination)?;
    Ok(())
}

#[cfg(not(windows))]
fn extract(package: &Path, directory: &Path, names: &[&str; 2]) -> Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(package)?));
    let mut seen = std::collections::HashSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        if !names.iter().any(|name| path == Path::new(name)) {
            continue;
        }
        if !entry.header().entry_type().is_file() || !seen.insert(path.clone()) || entry.size() > super::MAX_PACKAGE {
            return Err("Entrada inválida no pacote de atualização.".into());
        }
        entry.unpack(directory.join(path))?;
    }
    Ok(())
}

#[cfg(windows)]
fn extract(package: &Path, directory: &Path, names: &[&str; 2]) -> Result<()> {
    let mut archive = zip::ZipArchive::new(fs::File::open(package)?)?;
    for name in names {
        let mut entry = archive.by_name(name)?;
        if !entry.is_file() || entry.size() > super::MAX_PACKAGE {
            return Err("Entrada inválida no pacote de atualização.".into());
        }
        let mut output = fs::File::create(directory.join(name))?;
        std::io::copy(&mut entry, &mut output)?;
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn powershell() -> Command {
    use std::os::windows::process::CommandExt;
    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive"]).creation_flags(0x08000000); // CREATE_NO_WINDOW
    command
}
