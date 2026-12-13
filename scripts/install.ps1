& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'

    $architecture = $env:PROCESSOR_ARCHITECTURE
    if ($env:PROCESSOR_ARCHITEW6432) {
        $architecture = $env:PROCESSOR_ARCHITEW6432
    }
    if ($architecture -notin @('AMD64', 'ARM64')) {
        throw "Kuna publishes a Windows x64 executable. Unsupported Windows architecture: $architecture."
    }

    $release = Invoke-RestMethod -Uri 'https://api.github.com/repos/Noelo-Lab/kuna/releases/latest'
    $tag = $release.tag_name
    if ($tag -notmatch '^v[0-9]+\.[0-9]+$') {
        throw "Could not resolve the latest Kuna release: $tag"
    }
    $package = "kuna-$tag-windows-x86_64"
    $asset = $release.assets | Where-Object { $_.name -eq "$package.zip" }
    if ($asset.digest -notmatch '^sha256:([a-f0-9]{64})$') {
        throw "GitHub did not provide a SHA-256 digest for $package.zip."
    }
    $expectedHash = $Matches[1]

    $binDir = Join-Path $env:LOCALAPPDATA 'Programs\Kuna\bin'
    $destination = Join-Path $binDir 'kuna.exe'
    $work = Join-Path $binDir ('.kuna-install-' + [Guid]::NewGuid().ToString('N'))
    [void][IO.Directory]::CreateDirectory($work)
    try {
        $zip = Join-Path $work "$package.zip"
        Write-Host "Downloading Kuna $($tag.Substring(1)) for Windows x64"
        $url = "https://github.com/Noelo-Lab/kuna/releases/download/$tag/$package.zip"
        Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
        if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $expectedHash) {
            throw "SHA-256 mismatch for $package.zip."
        }
        Expand-Archive -LiteralPath $zip -DestinationPath $work
        $executable = Join-Path (Join-Path $work $package) 'kuna.exe'
        $version = & $executable --version
        if ($LASTEXITCODE -ne 0 -or $version -ne "kuna $($tag.Substring(1))") {
            throw "Unexpected version: $version"
        }

        if ([IO.File]::Exists($destination)) {
            [IO.File]::Replace($executable, $destination, (Join-Path $work 'previous.exe'))
        } else {
            [IO.File]::Move($executable, $destination)
        }
    } finally {
        Remove-Item -LiteralPath $work -Recurse -Force
    }

    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $userEntries = @($userPath -split ';' | Where-Object { $_ })
    if ($binDir -notin $userEntries) {
        [Environment]::SetEnvironmentVariable('Path', (($userEntries + $binDir) -join ';'), 'User')
    }
    if ($binDir -notin ($env:Path -split ';')) {
        $env:Path = "$binDir;$env:Path"
    }
    Write-Host "Installed $version to $destination"
}
