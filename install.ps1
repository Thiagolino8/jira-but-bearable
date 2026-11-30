& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'

    if ($env:OS -ne 'Windows_NT') {
        throw 'Este script é para Windows. No Linux e no macOS, use install.sh.'
    }
    $architecture = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    if ($architecture -ne 'AMD64') {
        throw 'O release para Windows requer x64.'
    }

    $releases = 'https://github.com/Thiagolino8/jira-but-bearable/releases'
    $workDir = Join-Path ([IO.Path]::GetTempPath()) "jbb-install-$([Guid]::NewGuid())"
    New-Item -ItemType Directory -Path $workDir | Out-Null

    try {
        $manifest = Join-Path $workDir 'SHA256SUMS.txt'
        Invoke-WebRequest -UseBasicParsing -Uri "$releases/latest/download/SHA256SUMS.txt" -OutFile $manifest
        $checksums = @(Get-Content -LiteralPath $manifest)
        $asset = $null

        foreach ($format in '-setup.exe', '.zip') {
            $pattern = '^([a-fA-F0-9]{64})\s+\*?(jira-but-bearable_([0-9]+\.[0-9]+\.[0-9]+(?:[+-][0-9A-Za-z.+-]+)?)_windows_x64' + [regex]::Escape($format) + ')$'
            $line = $checksums -match $pattern | Select-Object -First 1
            if ($line -match $pattern) {
                $hash = $Matches[1]
                $asset = $Matches[2]
                $version = $Matches[3]
                break
            }
        }
        if (-not $asset) {
            throw 'O release mais recente não tem pacote para Windows x64.'
        }

        Write-Host "Baixando $asset."
        $package = Join-Path $workDir $asset
        Invoke-WebRequest -UseBasicParsing -Uri "$releases/download/v$version/$asset" -OutFile $package
        if ((Get-FileHash -LiteralPath $package -Algorithm SHA256).Hash -ne $hash) {
            throw "Falha na verificação SHA-256 de $asset."
        }

        if ($format -eq '-setup.exe') {
            $installer = Start-Process -FilePath $package -ArgumentList '/S' -Wait -PassThru
            if ($installer.ExitCode -ne 0) {
                throw "O instalador do Windows retornou o código $($installer.ExitCode)."
            }
        } else {
            $programs = Join-Path $env:LOCALAPPDATA 'Programs'
            $destination = Join-Path $programs 'jira-but-bearable-portable'
            $staging = Join-Path $programs '.jira-but-bearable-install'
            New-Item -ItemType Directory -Path $programs -Force | Out-Null
            New-Item -ItemType Directory -Path $staging | Out-Null

            try {
                $newApp = Join-Path $staging 'novo'
                $previousApp = Join-Path $staging 'anterior'
                Expand-Archive -LiteralPath $package -DestinationPath $newApp
                if (-not (Test-Path -LiteralPath (Join-Path $newApp 'jbb.exe') -PathType Leaf) -or
                    -not (Test-Path -LiteralPath (Join-Path $newApp 'jbb-mcp.exe') -PathType Leaf)) {
                    throw 'O pacote portátil do Windows não contém jbb.exe e jbb-mcp.exe.'
                }
                if (Test-Path -LiteralPath $destination) {
                    Move-Item -LiteralPath $destination -Destination $previousApp
                }
                Move-Item -LiteralPath $newApp -Destination $destination
                Write-Host "Abra $(Join-Path $destination 'jbb.exe')."
            } finally {
                if ((Test-Path -LiteralPath $previousApp) -and -not (Test-Path -LiteralPath $destination)) {
                    Move-Item -LiteralPath $previousApp -Destination $destination
                }
                Remove-Item -LiteralPath $staging -Recurse -Force
            }
        }

        Write-Host "Jira but bearable $version instalado."
    } finally {
        Remove-Item -LiteralPath $workDir -Recurse -Force
    }
}
