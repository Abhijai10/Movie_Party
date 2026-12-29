$ErrorActionPreference = "Stop"
$version = $env:VERSION
$source = $env:SOURCE_SHA
if ($version -notmatch '^\d+\.\d+\.\d+$' -or $source -notmatch '^[0-9a-f]{40}$') { throw "Invalid exact identity" }
node "$PSScriptRoot/check-release-source.mjs" $source
if ($LASTEXITCODE -ne 0) { throw "Exact release source verification failed" }
$base = "target/x86_64-pc-windows-msvc/release"
$app = Join-Path $base "movie-party.exe"
$installers = @(Get-ChildItem (Join-Path $base "bundle/nsis") -File -Filter "*.exe")
if ($installers.Count -ne 1 -or !(Test-Path $app)) { throw "Expected one exact x64 application/installer" }
$installer = $installers[0].FullName
$runtime = (Resolve-Path "src-tauri/mpv_runtime/mpv-2.dll").Path
$destination = "release-artifacts/v$version/$source"
if (Test-Path -LiteralPath $destination) { throw "Refusing to replace an immutable candidate" }
$stagingRoot = "release-artifacts/.staging"
New-Item -ItemType Directory -Path $stagingRoot -Force | Out-Null
$stage = Join-Path $stagingRoot ([Guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $stage | Out-Null
try {
  $unpacked = Join-Path $stage "extracted"
  & "C:\Program Files\7-Zip\7z.exe" x $installer "-o$unpacked" -y | Out-Null
  if ($LASTEXITCODE -ne 0) { throw "Cannot inspect actual NSIS package contents" }
  function ExactOne($name) {
    $files = @(Get-ChildItem -LiteralPath $unpacked -Recurse -File -Filter $name)
    if ($files.Count -ne 1) { throw "Missing/ambiguous NSIS payload $name" }
    return $files[0].FullName
  }
  $packApp = ExactOne "movie-party.exe"
  $packDll = ExactOne "mpv-2.dll"
  $packNotices = ExactOne "THIRD_PARTY_NOTICES.md"
  $packPin = ExactOne "upstream-pin.json"
  $upstreamPin = Join-Path $PSScriptRoot "windows-lgpl-pin.json"
  function SameBytes($a,$b) {
    if ((Get-FileHash -LiteralPath $a).Hash -ne (Get-FileHash -LiteralPath $b).Hash) { throw "Packed file differs: $a" }
  }
  SameBytes $packApp $app
  SameBytes $packDll $runtime
  SameBytes $packPin $upstreamPin
  SameBytes (ExactOne "LICENSE.LGPL") "src-tauri/mpv_runtime/windows-upstream/LICENSE.LGPL"
  SameBytes (ExactOne "build-details.md") "src-tauri/mpv_runtime/windows-upstream/build-details.md"
  SameBytes $packNotices "src-tauri/third-party/THIRD_PARTY_NOTICES.md"
  $desktopSignature = (Get-AuthenticodeSignature -LiteralPath $packApp).Status
  $installerSignature = (Get-AuthenticodeSignature -LiteralPath $installer).Status
  $status = if ($desktopSignature -eq "Valid" -and $installerSignature -eq "Valid") { "authenticode-valid" } else { "unsigned-or-untrusted" }
  $report = Join-Path $stage "inspection.json"
  node "$PSScriptRoot/verify-windows-package.mjs" --inspect $packApp $packDll $installer $source $version $packNotices $status $report
  if ($LASTEXITCODE -ne 0) { throw "Exact packaged Windows identity inspection failed" }
  $proof = Get-Content $report -Raw | ConvertFrom-Json
  $name = "Movie-Party-v$version-$($source.Substring(0,12))-windows-x64-setup.exe"
  $candidate = Join-Path $stage "candidate"
  New-Item -ItemType Directory -Path $candidate | Out-Null
  Copy-Item -LiteralPath $installer -Destination (Join-Path $candidate $name)
  $prov = [ordered]@{ schema=1; product="Movie Party"; version=$version; source_sha=$source; protocol="1.0"; platform="windows-x64";
    verification=$proof.verification; architecture=$proof.architecture; embedded_identity=$proof.embedded_identity; embedded_qualification=$proof.embedded_qualification;
    signature_status=$proof.signature_status; deep_link=$proof.deep_link; phone_remote=$proof.phone_remote;
    native_closure=$proof.native_closure; licensing_verified=$false;
    artifact=[ordered]@{name=$name; size=$proof.artifact.size; sha256=$proof.artifact.sha256} }
  $provPath = Join-Path $candidate "release-provenance.json"
  [IO.File]::WriteAllText($provPath,($prov | ConvertTo-Json -Depth 20)+[Environment]::NewLine)
  $sums = @("$($proof.artifact.sha256)  $name","$((Get-FileHash -LiteralPath $provPath).Hash.ToLowerInvariant())  release-provenance.json")
  [IO.File]::WriteAllText((Join-Path $candidate "SHA256SUMS"),($sums -join [Environment]::NewLine)+[Environment]::NewLine)
  New-Item -ItemType Directory -Path (Split-Path -Parent $destination) -Force | Out-Null
  if (Test-Path -LiteralPath $destination) { throw "Immutable candidate appeared" }
  node "$PSScriptRoot/check-release-source.mjs" $source
  if ($LASTEXITCODE -ne 0) { throw "Exact release source changed during staging" }
  [IO.Directory]::Move((Resolve-Path $candidate).Path,[IO.Path]::GetFullPath($destination))
} finally {
  Remove-Item -LiteralPath $stage -Force -Recurse
}
