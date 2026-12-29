# Build the selected native ABI from a local, source-only Git reference. Run from the workspace root.
param([string]$Source, [switch]$Static)
$ErrorActionPreference = 'Stop'
$revision = '8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0'
if (!$Source) {
    $root = Split-Path -Parent (git rev-parse --path-format=absolute --git-common-dir)
    $Source = Join-Path $root '.references/tinyasr'
}
$Source = (Resolve-Path -LiteralPath $Source).Path
git --no-lazy-fetch -C $Source diff --cached --quiet $revision -- Cargo.toml src
if ($LASTEXITCODE) { throw "Expected TinyASR sources at $revision" }

# Export only pinned index entries, even when the checkout also contains local edits or weights.
$dest = New-Item -ItemType Directory -Force "local-data/tinyasr-$revision"
$prefix = $dest.FullName.Replace([char]92, [char]47) + '/'
$files = git --no-lazy-fetch -C $Source ls-files -- Cargo.toml src
if ($LASTEXITCODE -or !$files) { throw 'Missing TinyASR index' }
git --no-lazy-fetch -C $Source checkout-index --force --prefix=$prefix -- @files
if ($LASTEXITCODE) { throw 'Missing TinyASR source. See docs/ASR.md.' }
Add-Content -Encoding ASCII -LiteralPath "$dest/Cargo.toml" -Value '[workspace]'

# The Rust host supplies std already. Link the native objects from an rlib without LTO.
$options = @('--offline', '--release', '--features', 'c-api', '--lib', '--message-format=json-render-diagnostics')
if ($Static) {
    $options += @('--crate-type', 'rlib', '--config', 'profile.release.lto=false')
} else {
    $options += @('--crate-type', 'cdylib')
}
$artifacts = cargo rustc --manifest-path "$dest/Cargo.toml" @options | ForEach-Object { ConvertFrom-Json $_ }
if ($LASTEXITCODE) { throw 'TinyASR build failed' }
if ($Static) {
    $archive = $artifacts.filenames | Where-Object { $_ -like '*.rlib' }
    $name = if ($env:OS -eq 'Windows_NT') { 'tinyasr.lib' } else { 'libtinyasr.a' }
    Copy-Item -LiteralPath $archive -Destination "$dest/$name" -Force
    $env:SPEECH_TINYASR_STATIC_DIR = $dest.FullName
    Write-Output "SPEECH_TINYASR_STATIC_DIR=$env:SPEECH_TINYASR_STATIC_DIR"
} else {
    $library = $artifacts.filenames | Where-Object { $_ -match '[.](dll|so|dylib)$' }
    $env:SPEECH_TINYASR_LIBRARY = (Resolve-Path -LiteralPath $library).Path
    Remove-Item -LiteralPath Env:SPEECH_TINYASR_STATIC_DIR -ErrorAction SilentlyContinue
    Write-Output "SPEECH_TINYASR_LIBRARY=$env:SPEECH_TINYASR_LIBRARY"
}
