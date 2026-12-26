# Installs the latest Basamento release for this user, without administrator rights:
#
#   irm https://github.com/UniverLab/basamento/releases/latest/download/install.ps1 | iex
#
# The archive is checked against SHA256SUMS.txt of the same release. A missing entry or a
# checksum that does not match stops the install before anything is written.
#
# Environment:
#   BASAMENTO_INSTALL_DIR  where the binary goes (default: %LOCALAPPDATA%\Programs\basamento)
#   BASAMENTO_RELEASE_BASE the releases URL (default: GitHub's; a test points it elsewhere)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$base = if ($env:BASAMENTO_RELEASE_BASE) { $env:BASAMENTO_RELEASE_BASE } else { 'https://github.com/UniverLab/basamento/releases' }
$dest = if ($env:BASAMENTO_INSTALL_DIR) { $env:BASAMENTO_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\basamento' }

function Fail([string]$Message) {
  throw "install: $Message"
}

# Latest tag: the address GitHub redirects the latest release to, e.g. v0.1.0.
function Get-LatestTag {
  $request = [System.Net.WebRequest]::Create("$base/latest")
  $request.AllowAutoRedirect = $true
  try {
    $response = $request.GetResponse()
    $url = $response.ResponseUri.AbsoluteUri
    $response.Close()
  } catch {
    Fail "cannot reach $base"
  }
  $tag = $url.TrimEnd('/').Split('/')[-1]
  if ($tag -notmatch '^v\d+\.\d+\.\d+') { Fail "no published release found at $base" }
  return $tag
}

$arch = $env:PROCESSOR_ARCHITECTURE
if ($arch -ne 'AMD64') { Fail "no Basamento release for Windows $arch" }
$target = 'x86_64-pc-windows-msvc'

$tag = Get-LatestTag
$version = $tag.Substring(1)
$name = "basamento-$tag-$target.zip"
$url = "$base/download/$tag"

$work = Join-Path ([System.IO.Path]::GetTempPath()) ([System.Guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $work | Out-Null
try {
  Write-Output "Installing Basamento $version for $target"
  $archive = Join-Path $work $name
  $sums = Join-Path $work 'SHA256SUMS.txt'
  Invoke-WebRequest -Uri "$url/$name" -OutFile $archive -UseBasicParsing
  Invoke-WebRequest -Uri "$url/SHA256SUMS.txt" -OutFile $sums -UseBasicParsing

  # One entry for the archive, with the file name as the last field (`sha  name` or `sha *name`).
  $entries = @(Get-Content $sums | Where-Object { $_ -match '^\s*([0-9a-fA-F]{64})\s+\*?(.+?)\s*$' -and $Matches[2] -eq $name })
  if ($entries.Count -ne 1) { Fail "SHA256SUMS.txt has no single entry for $name; nothing installed" }
  $want = ($entries[0] -split '\s+')[0].ToLowerInvariant()
  $got = (Get-FileHash -Algorithm SHA256 -Path $archive).Hash.ToLowerInvariant()
  if ($got -ne $want) { Fail "checksum mismatch for $name (expected $want, got $got); nothing installed" }

  $unpacked = Join-Path $work 'unpacked'
  Expand-Archive -Path $archive -DestinationPath $unpacked
  $bins = @(Get-ChildItem -Path $unpacked -Recurse -File -Filter 'basamento.exe')
  if ($bins.Count -ne 1) { Fail 'the archive does not hold exactly one basamento.exe' }

  New-Item -ItemType Directory -Path $dest -Force | Out-Null
  Copy-Item -Path $bins[0].FullName -Destination (Join-Path $dest 'basamento.exe') -Force
  Write-Output "Installed $version to $(Join-Path $dest 'basamento.exe')"
  $onPath = ($env:Path -split ';') -contains $dest
  if (-not $onPath) { Write-Output "Add $dest to your PATH to run basamento from any folder." }
} finally {
  Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
