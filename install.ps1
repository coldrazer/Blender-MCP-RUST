# One-line installer for Blender-MCP-RUST (Windows PowerShell)
# Usage: irm https://raw.githubusercontent.com/coldrazer/Blender-MCP-RUST/main/install.ps1 | iex
$ErrorActionPreference = "Stop"

$Repo = "coldrazer/Blender-MCP-RUST"
$Target = "x86_64-pc-windows-msvc"
$Archive = "blender-mcp-rust-$Target.zip"
$InstallDir = if ($env:BLENDER_MCP_INSTALL_DIR) { $env:BLENDER_MCP_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "Blender-MCP-RUST\bin" }
$BinPath = Join-Path $InstallDir "blender-mcp-rust.exe"

Write-Host "[blender-mcp-rust] Installing to $InstallDir..."
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("blender-mcp-rust-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $DownloadUrl = "https://github.com/$Repo/releases/latest/download/$Archive"
    $ZipPath = Join-Path $TmpDir $Archive
    $Downloaded = $false
    try {
        Invoke-WebRequest -Uri $DownloadUrl -OutFile $ZipPath -UseBasicParsing
        $Downloaded = $true
    } catch {
        $Downloaded = $false
    }

    if ($Downloaded) {
        Expand-Archive -Path $ZipPath -DestinationPath $TmpDir -Force
        Copy-Item -Path (Join-Path $TmpDir "blender-mcp-rust.exe") -Destination $BinPath -Force
        Write-Host "[blender-mcp-rust] Installed $BinPath"
    } elseif (Get-Command cargo -ErrorAction SilentlyContinue) {
        Write-Host "[blender-mcp-rust] Prebuilt release unavailable; building from source with cargo..."
        cargo install --git "https://github.com/$Repo.git" --locked --force
        $BinPath = (Get-Command blender-mcp-rust).Source
    } else {
        throw "No prebuilt release found and cargo is not installed. Install Rust from https://rustup.rs and retry."
    }

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if ($UserPath -notlike "*$InstallDir*") {
        [Environment]::SetEnvironmentVariable("Path", "$UserPath;$InstallDir", "User")
        Write-Host "[blender-mcp-rust] Added $InstallDir to User PATH (reopen terminal to take effect)."
    }

    if ($env:BLENDER_MCP_SKIP_SETUP -ne "1") {
        & $BinPath setup
    }
} finally {
    Remove-Item -Recurse -Force $TmpDir -ErrorAction SilentlyContinue
}
