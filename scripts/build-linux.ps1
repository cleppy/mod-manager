$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $false

function Exit-WslMissing {
    $utf8 = New-Object System.Text.UTF8Encoding $false
    [Console]::OutputEncoding = $utf8
    $OutputEncoding = $utf8
    Write-Output "WSL is not installed. Installing WSL requires administrator privileges and a restart; this script will not install it automatically."
    exit 2
}

try {
    $previous = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    $listing = & wsl -l -v 2>&1 | Out-String
    $code = $LASTEXITCODE
    $ErrorActionPreference = $previous
} catch {
    Exit-WslMissing
}

if ($null -eq $code -or $code -ne 0) {
    Exit-WslMissing
}

$text = $listing -replace [char]0, ""
if ($text -match "no installed distributions") {
    Exit-WslMissing
}

$hasDistro = $false
foreach ($line in ($text -split "\r?\n")) {
    if ($line -match '^\s*\*?\s*\S+\s+\S+\s+[12]\s*$') {
        $hasDistro = $true
        break
    }
}
if (-not $hasDistro) {
    Exit-WslMissing
}

$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")).Path
if ($repo -notmatch '^([A-Za-z]):\\(.*)$') {
    Write-Output "Cannot map $repo into an existing WSL distro."
    exit 1
}

$drive = $Matches[1].ToLower()
$rest = $Matches[2] -replace '\\', '/'
$wslRepo = "/mnt/$drive/$rest"
$quoted = $wslRepo.Replace("'", "'\''")

& wsl -e bash -lc "cd '$quoted' && exec bash ./scripts/build-linux.sh"
if ($null -eq $LASTEXITCODE) { exit 1 }
exit $LASTEXITCODE
