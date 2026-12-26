# Proves a release binary on a clean system: create a collection, fill it, search it by words.
param([Parameter(Mandatory = $true)][string]$Binary)
$ErrorActionPreference = 'Stop'
$bin = (Resolve-Path $Binary).Path
$work = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
$env:BASAMENTO_HOME = Join-Path $work 'home'
$notes = Join-Path $work 'notes'
New-Item -ItemType Directory -Force -Path $notes | Out-Null
Set-Content -Path (Join-Path $notes 'shop.md') -Value "# Workshop`n`nThe lathe is oiled every Monday."
Set-Location $notes
& $bin init
if ($LASTEXITCODE -ne 0) { throw 'init failed' }
& $bin sync
if ($LASTEXITCODE -ne 0) { throw 'sync failed' }
$found = & $bin query lathe --mode words
if ($LASTEXITCODE -ne 0) { throw 'query failed' }
$found
if (-not ($found -match 'shop\.md')) { throw 'the passage was not found' }
