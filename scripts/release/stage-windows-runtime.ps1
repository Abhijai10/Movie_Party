$ErrorActionPreference = "Stop"
$pin = Get-Content "$PSScriptRoot/windows-lgpl-pin.json" -Raw | ConvertFrom-Json
$workspace = Join-Path $env:RUNNER_TEMP ("mpv-lgpl-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $workspace | Out-Null
try {
  $archive = Join-Path $workspace "runtime.zip"
  Invoke-WebRequest -Uri $pin.url -OutFile $archive
  if ((Get-Item $archive).Length -ne $pin.bytes -or
      (Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash.ToLowerInvariant() -ne $pin.sha256) {
    throw "Pinned upstream LGPL archive digest mismatch. Never substitute a GPL or unverified build."
  }
  $extract = Join-Path $workspace "extracted"
  Expand-Archive -LiteralPath $archive -DestinationPath $extract
  $dll = @(Get-ChildItem -Path $extract -Recurse -File | Where-Object { $_.Name -in @('libmpv-2.dll','mpv-2.dll') })
  if ($dll.Count -ne 1) { throw "Missing or ambiguous official x64 DLL" }
  $stage = "src-tauri/mpv_runtime"
  New-Item -ItemType Directory -Force -Path $stage | Out-Null
  if (Test-Path "$stage/mpv-2.dll") { throw "Refusing to overwrite an existing runtime" }
  Copy-Item -LiteralPath $dll[0].FullName -Destination "$stage/mpv-2.dll"
  $notices = @(Get-ChildItem -Path $extract -Recurse -File | Where-Object {
    $_.Name -eq "build-details.md" -or $_.Name -match '^(LICENSE|COPYING|NOTICE|Copyright)([._-].*|$)'
  })
  if ($notices.Count -eq 0) { throw "Upstream LGPL license material was absent; refusing release packaging" }
  $licenseDir = Join-Path $stage "windows-upstream"
  New-Item -ItemType Directory -Force -Path $licenseDir | Out-Null
  foreach($notice in $notices) {
    $relative = [IO.Path]::GetRelativePath($extract,$notice.FullName)
    $dest = Join-Path $licenseDir $relative
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dest) | Out-Null
    Copy-Item -LiteralPath $notice.FullName -Destination $dest
  }
  foreach($file in @("LICENSE.LGPL","build-details.md")) {
    if (!(Test-Path "$licenseDir/$file") -or
        (Get-FileHash -LiteralPath "$licenseDir/$file").Hash.ToLowerInvariant() -ne $pin.payload_sha256.$file) {
      throw "Exact upstream notice/build details missing or mismatched: $file"
    }
  }
  if ((Get-FileHash -LiteralPath "$stage/mpv-2.dll").Hash.ToLowerInvariant() -ne $pin.payload_sha256.'libmpv-2.dll') {
    throw "Exact official DLL payload mismatch"
  }
  Copy-Item "$PSScriptRoot/windows-lgpl-pin.json" "$licenseDir/upstream-pin.json"
  node "$PSScriptRoot/verify-windows-package.mjs" --dll "$stage/mpv-2.dll"
  if ($LASTEXITCODE -ne 0) { throw "Pinned DLL is not the declared x64 PE runtime" }
} finally {
  Remove-Item -LiteralPath $workspace -Recurse -Force
}
