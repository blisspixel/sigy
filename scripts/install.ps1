& {
$previousLocation = Get-Location
$previousEnvironment = @{}
foreach ($name in @('Path','SIGY_GIT_COMMIT','GIT_TERMINAL_PROMPT','GIT_CONFIG_GLOBAL','CARGO_HOME','CARGO_INSTALL_ROOT')) {
    $previousEnvironment[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
}
$installLock = $null
try {
# Install sigy from https://github.com/blisspixel/sigy. This is not cargo verify.
$ErrorActionPreference = "Stop"
if (Get-Variable PSNativeCommandUseErrorActionPreference -ErrorAction SilentlyContinue) {
    $PSNativeCommandUseErrorActionPreference = $false
}
$env:GIT_TERMINAL_PROMPT = "0"
$env:GIT_CONFIG_NOSYSTEM = "1"
if (-not $env:GIT_CONFIG_GLOBAL) {
    $env:GIT_CONFIG_GLOBAL = "NUL"
}
Remove-Item Env:GIT_CONFIG_PARAMETERS -ErrorAction SilentlyContinue
Remove-Item Env:GIT_CONFIG_COUNT -ErrorAction SilentlyContinue
Remove-Item Env:GIT_SSH_COMMAND -ErrorAction SilentlyContinue
Remove-Item Env:GIT_ASKPASS -ErrorAction SilentlyContinue
Remove-Item Env:SSH_ASKPASS -ErrorAction SilentlyContinue
Remove-Item Env:GIT_EXEC_PATH -ErrorAction SilentlyContinue
$gitFlags = @('-c', 'core.abbrev=40', '-c', 'core.fsmonitor=', '-c', 'core.hooksPath=NUL', '-c', 'http.followRedirects=false', '-c', 'http.sslVerify=true', '-c', 'http.proxy=', '-c', 'protocol.version=2', '-c', 'transfer.fsckObjects=true')

foreach ($name in @('CARGO_HOME','CARGO_INSTALL_ROOT')) {
    $value = [Environment]::GetEnvironmentVariable($name, 'Process')
    if ($value) {
        [Environment]::SetEnvironmentVariable($name,
            [IO.Path]::GetFullPath([IO.Path]::Combine($previousLocation.ProviderPath, $value)), 'Process')
    }
}

$repo = "https://github.com/blisspixel/sigy.git"
$metadata = Join-Path $env:USERPROFILE ".sigy"
[void][IO.Directory]::CreateDirectory($metadata)
try { $installLock = [IO.File]::Open((Join-Path $metadata "install.lock"), [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None) }
catch { throw "Another Sigy installation is active, or its lock cannot be opened." }

# Fence any previous asynchronous handoff while this installer owns the shared lock.
$updateStatus = Join-Path $metadata 'update-status.json'
if (Test-Path -LiteralPath $updateStatus) {
    $receiptStream = [IO.File]::OpenRead($updateStatus)
    try {
        $receiptBytes = New-Object byte[] 8193
        $receiptLength = 0
        while ($receiptLength -lt $receiptBytes.Length) {
            $count = $receiptStream.Read($receiptBytes, $receiptLength, $receiptBytes.Length - $receiptLength)
            if ($count -eq 0) { break }
            $receiptLength += $count
        }
        if ($receiptLength -gt 8192) { throw 'Update receipt exceeds its byte bound.' }
        $receipt = ([Text.UTF8Encoding]::new($false, $true).GetString($receiptBytes, 0, $receiptLength) | ConvertFrom-Json)
    } finally { $receiptStream.Dispose() }
    if ($receipt.protocol -ne 1 -or $receipt.operation -cnotmatch '^[0-9]+-[0-9]+$' -or $receipt.commit -cnotmatch '^[0-9a-f]{40}$') { throw 'Cannot safely fence an invalid update receipt.' }
    if ($receipt.state -in @('pending','running')) {
        $receipt.state = 'failed'
        $receipt.reason = 'installer-superseded'
        $fencedBytes = [Text.UTF8Encoding]::new($false).GetBytes(($receipt | ConvertTo-Json -Compress))
        if ($fencedBytes.Length -gt 8192) { throw 'Fenced update receipt exceeds its byte bound.' }
        $fencedPath = $updateStatus + '.installer.tmp'
        [IO.File]::WriteAllBytes($fencedPath, $fencedBytes)
        [IO.File]::Replace($fencedPath, $updateStatus, [System.Management.Automation.Language.NullString]::Value)
    }
}

function Find-SigyCommand {
    param([Parameter(Mandatory = $true)][string]$Name)
    # Filesystem probe. App execution aliases are reparse points and can stall
    # a missing-tool check, so those directories are skipped.
    if ($Name -notmatch '^[A-Za-z0-9._-]+$') { return $null }
    $extensions = @('.COM', '.EXE', '.BAT', '.CMD')
    $pathExt = [Environment]::GetEnvironmentVariable('PATHEXT', 'Process')
    if ($pathExt) {
        $parsed = New-Object System.Collections.Generic.List[string]
        foreach ($item in $pathExt.Split(';')) {
            if ($item -match '^\.[A-Za-z0-9]+$') { [void]$parsed.Add($item) }
        }
        if ($parsed.Count -gt 0) { $extensions = $parsed }
    }
    $seen = 0
    foreach ($entry in ($env:Path -split ';')) {
        if ($seen -ge 256) { break }
        $seen++
        if (-not $entry) { continue }
        $directory = $entry.Trim().Trim('"')
        if (-not $directory) { continue }
        if ($directory -like '*\WindowsApps' -or $directory -like '*/WindowsApps') { continue }
        if (-not [IO.Directory]::Exists($directory)) { continue }
        foreach ($extension in $extensions) {
            $candidate = [IO.Path]::Combine($directory, $Name + $extension)
            if ([IO.File]::Exists($candidate)) { return $candidate }
        }
    }
    return $null
}

function Invoke-SigyGit {
    param([Parameter(ValueFromRemainingArguments = $true)][string[]]$GitArgs)
    $useGh = $false
    $gh = Find-SigyCommand 'gh'
    if ($gh) {
        $previous = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        & $gh auth status *> $null
        if ($LASTEXITCODE -eq 0) {
            $useGh = $true
        }
        $ErrorActionPreference = $previous
    }
    if ($useGh) {
        & git @gitFlags -c credential.helper= -c "credential.helper=!gh auth git-credential" @GitArgs
    } else {
        & git @gitFlags -c credential.helper= @GitArgs
    }
    if ($LASTEXITCODE -ne 0) {
        throw "git failed with exit code $LASTEXITCODE"
    }
}

function Assert-SigyManagedSource {
    param([string]$SourceRoot)
    $origin = & git -C $SourceRoot @gitFlags config --local --get remote.origin.url 2>$null
    if ($LASTEXITCODE -ne 0 -or [string]$origin -ne $repo) {
        throw "Managed sigy source origin is not $repo."
    }
    $dirty = & git -C $SourceRoot @gitFlags status --porcelain=v1 --untracked-files=all 2>$null
    if ($LASTEXITCODE -ne 0 -or $dirty) {
        throw "Managed sigy source has local changes or cannot be inspected. Preserve it and use a clean source directory."
    }
    foreach ($pattern in @('^url\..*\.insteadof$', '^http\.extraheader$')) {
        & git -C $SourceRoot @gitFlags config --local --get-regexp $pattern 2>$null | Out-Null
        if ($LASTEXITCODE -eq 0) {
            throw "Managed sigy source git config rewrites network requests."
        }
        if ($LASTEXITCODE -ne 1) {
            throw "Cannot inspect managed sigy source git config."
        }
    }
}
$root = $null
$fromGitHub = $false

if ($env:SIGY_SRC) {
    $root = $env:SIGY_SRC
    $fromGitHub = $true
} elseif ($PSScriptRoot) {
    $candidate = Split-Path -Parent $PSScriptRoot
    if (Test-Path -LiteralPath (Join-Path $candidate "crates\sigy\Cargo.toml")) {
        $root = $candidate
    }
}

if (-not $root) {
    $root = Join-Path $env:USERPROFILE ".sigy\src"
    $fromGitHub = $true
}

$root = [System.IO.Path]::GetFullPath([System.IO.Path]::Combine((Get-Location).ProviderPath, $root))

if ($fromGitHub) {
    if (-not (Find-SigyCommand 'git')) {
        throw "git is missing. Install Git to fetch $repo."
    }
    $parent = [System.IO.Path]::GetDirectoryName($root)
    if ($parent) {
        [void][System.IO.Directory]::CreateDirectory($parent)
    }
    if (-not (Test-Path -LiteralPath (Join-Path $root ".git"))) {
        if (Test-Path -LiteralPath $root) {
            throw "$root exists and is not a sigy checkout."
        }
        Invoke-SigyGit clone --depth 1 --branch main -- $repo $root
    }
    Assert-SigyManagedSource $root
    Invoke-SigyGit -C $root fetch --depth 1 -- $repo main
    Invoke-SigyGit -C $root checkout --detach FETCH_HEAD
    Assert-SigyManagedSource $root
}

Set-Location -LiteralPath $root

$cargoRoot = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$cargoHome = Join-Path $cargoRoot "bin"
if (Test-Path -LiteralPath (Join-Path $cargoHome "cargo.exe")) {
    $env:Path = "$cargoHome;$env:Path"
}

if (-not (Find-SigyCommand 'cargo')) {
    Write-Host "Installing Rust 1.101.0 for the current user."
    $installer = Join-Path $env:TEMP "rustup-init.exe"
    $rustupArch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'aarch64' } else { 'x86_64' }
    Invoke-WebRequest -Uri "https://win.rustup.rs/$rustupArch" -OutFile $installer
    & $installer -y --default-toolchain 1.101.0 --profile minimal
    if ($LASTEXITCODE -ne 0) {
        throw "rustup-init failed with exit code $LASTEXITCODE"
    }
    $env:Path = "$cargoHome;$env:Path"
}

$commit = ""
Remove-Item Env:SIGY_GIT_COMMIT -ErrorAction SilentlyContinue
$resolvedCommit = & git -C $root @gitFlags rev-parse HEAD 2>$null
if ($LASTEXITCODE -eq 0 -and $resolvedCommit) {
    $localChanges = & git -C $root @gitFlags status --porcelain=v1 --untracked-files=all 2>$null
    if ($LASTEXITCODE -eq 0 -and -not $localChanges) {
        $commit = ([string]$resolvedCommit).Trim()
        $env:SIGY_GIT_COMMIT = $commit
    }
}

$staging = Join-Path $metadata "stage-$([Guid]::NewGuid().ToString('N'))"
[void][System.IO.Directory]::CreateDirectory($staging)
try {
    if ($commit) {
        $stagingArchive = Join-Path $staging "archive.tar"
        & git -C $root @gitFlags archive --format=tar --output=$stagingArchive $commit 2>$null
        $extracted = $false
        if ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $stagingArchive)) {
            & tar.exe -xf $stagingArchive -C $staging 2>$null
            if ($LASTEXITCODE -eq 0) {
                $extracted = $true
            }
            Remove-Item -LiteralPath $stagingArchive -Force -ErrorAction SilentlyContinue
        }
        if (-not $extracted) {
            throw "Failed to extract git archive for $commit"
        }
    } else {
        Copy-Item -Path (Join-Path $root "*") -Destination $staging -Recurse -Force
    }
    Set-Location -LiteralPath $staging
    & cargo install --path crates/sigy --locked --force
    if ($LASTEXITCODE -ne 0) {
        throw "cargo install failed with exit code $LASTEXITCODE"
    }
    if ($env:SIGY_WITH_DESKTOP -eq "1") {
        & cargo install --path crates/sigy-desktop --locked --force
        if ($LASTEXITCODE -ne 0) {
            throw "cargo install sigy-desktop failed with exit code $LASTEXITCODE"
        }
    }
} finally {
    Set-Location -LiteralPath $root
    if (Test-Path -LiteralPath $staging) {
        Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
    }
}

if ($commit) {
    $afterCommit = & git -C $root @gitFlags rev-parse HEAD 2>$null
    if ($LASTEXITCODE -ne 0 -or [string]$afterCommit -cne $commit) {
        throw "Source commit changed during installation; installation identity is unproven."
    }
    $afterChanges = & git -C $root @gitFlags status --porcelain=v1 --untracked-files=all 2>$null
    if ($LASTEXITCODE -ne 0 -or $afterChanges) {
        throw "Source changed during installation; installation identity is unproven."
    }
}

if ($commit) {
    $meta = Join-Path $env:USERPROFILE ".sigy"
    [void][System.IO.Directory]::CreateDirectory($meta)
    Set-Content -LiteralPath (Join-Path $meta "installed-commit") -Value $commit
    Write-Host "Installed sigy at $commit."
} else {
    $meta = Join-Path $env:USERPROFILE ".sigy"
    [void][System.IO.Directory]::CreateDirectory($meta)
    Set-Content -LiteralPath (Join-Path $meta "installed-commit") -Value ""
    Write-Host "Installed sigy without a clean commit identity."
}
Write-Host "Check later with: sigy update --check"
Write-Host "Install a newer main commit with: sigy update"
Write-Host "Start with: sigy init --radio"
Write-Host "Open the explorer with: sigy tui"
if ($env:SIGY_WITH_DESKTOP -eq "1") {
    Write-Host "Open the native desktop app with: sigy-desktop"
} else {
    Write-Host "Optional native desktop app: set SIGY_WITH_DESKTOP=1 and re-run this installer"
}
if (-not (Find-SigyCommand 'ffmpeg')) {
    Write-Host "Recording and playback need a trusted FFmpeg. This script does not download it."
}

} finally {
    if ($installLock) { $installLock.Dispose() }
    foreach ($name in $previousEnvironment.Keys) {
        [Environment]::SetEnvironmentVariable($name, $previousEnvironment[$name], 'Process')
    }
    Set-Location -LiteralPath $previousLocation.ProviderPath
}
}
