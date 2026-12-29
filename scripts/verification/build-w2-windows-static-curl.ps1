# Owned developer-only W2 static Schannel dependency + actual C ABI proof.
# No product build/installation, no provider, no network downloads, no global
# environment, registry or certificate changes. Run as normal current-user.
param(
    [Parameter(Mandatory=$true)][string]$InputDirectory,
    [Parameter(Mandatory=$true)][string]$PinSHA256,
    [Parameter(Mandatory=$true)][string]$ShimSHA256,
    [Parameter(Mandatory=$true)][string]$ProbeSHA256,
    [Parameter(Mandatory=$true)][string]$RustPrefix,
    [Parameter(Mandatory=$true)][string]$RustReceiptSHA256
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version 2.0
$clock=[Diagnostics.Stopwatch]::StartNew()
$utf8=[Text.UTF8Encoding]::new($false)
function Need([bool]$Okay,[string]$Why){if(-not $Okay){throw $Why}}
function Sha([string]$Path){return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()}
# CMake serializes RC compiler paths into generated CMake code; native backslashes
# must not be interpreted as escapes. Keep the real verified tool paths unchanged.
function CMakePath([string]$Path){return $Path.Replace('\','/')}
function Guard {
    Need ($clock.Elapsed.TotalSeconds -lt 900) '15-minute dependency limit'
    Need ([IO.DriveInfo]::new('C:\').AvailableFreeSpace -ge 15GB) 'Guest C: residual limit'
}
$principal=[Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
Need (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) -and [Diagnostics.Process]::GetCurrentProcess().SessionId -gt 0) 'Normal signed-in user required'
Need ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString() -eq 'Arm64') 'Expected assessed Windows ARM64 guest'
$os=Get-CimInstance Win32_OperatingSystem
Need ([int64]$os.FreePhysicalMemory -ge 1048576) 'Guest needs at least 1024MiB free for sequential CMake/MSVC build'
Need ([IO.DriveInfo]::new('C:\').AvailableFreeSpace -ge 20GB) 'Guest C: start limit'
$base=[IO.Path]::GetFullPath($env:LOCALAPPDATA)
Need ($base.StartsWith('C:\',[StringComparison]::OrdinalIgnoreCase)) 'Expected local AppData'
$parent=$base
while($parent){
    $item=Get-Item -LiteralPath $parent -Force
    Need ($item.PSIsContainer -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -eq 0) 'AppData ancestor reparse'
    $parent=Split-Path -Parent $parent
}
foreach($h in @($PinSHA256,$ShimSHA256,$ProbeSHA256,$RustReceiptSHA256)){Need ($h -match '^[a-fA-F0-9]{64}$') 'Expected exact reviewed SHA256'}
$pinSource=Join-Path $InputDirectory 'windows-native-curl-pin.json'
Need ((Sha $pinSource) -ceq $PinSHA256.ToLowerInvariant()) 'Reviewed pin digest mismatch'
$pin=Get-Content -LiteralPath $pinSource -Raw|ConvertFrom-Json
Need ($pin.version -ceq '8.24.0' -and -not $pin.releaseEnabled -and $null -eq $pin.artifactSHA256) 'Only the unpromoted signed source candidate is accepted'
Need ($pin.source.sha256 -ceq 'fc2186817a3966cc99567da5d7284bcd5ed0538d654a634f666ebeeeebe4b174' -and $pin.source.publisherFingerprint -ceq '27EDEAF22F3ABCEB50DB9A125CC908FDB71E12C2') 'Pinned publisher/source mismatch'
$receiptPath=Join-Path (Split-Path -Parent $RustPrefix) 'e\receipt.json'
Need ((Sha $receiptPath) -ceq $RustReceiptSHA256.ToLowerInvariant()) 'Portable Rust receipt mismatch'
$rust=Join-Path $RustPrefix 'bin\rustc.exe'
Need ((Sha $rust) -ceq 'b62c2da5a7b07a456019cf3db600b8d0146afa40819d970a21d0cfa63f6f58fd') 'Portable compiler mismatch'
$root=Join-Path $base ('MPW2Curl824-'+[Guid]::NewGuid().ToString('N').Substring(0,12))
Need (-not (Test-Path -LiteralPath $root)) 'Unique root collision'
[void][IO.Directory]::CreateDirectory($root)
foreach($n in @('source','build','prefix','tmp','home','logs','probe')){[void][IO.Directory]::CreateDirectory((Join-Path $root $n))}
Write-Output ('W2_CURL_OWNED_ROOT '+$root)
function Run([string]$Tag,[string]$Exe,[string[]]$Arguments,[int]$Seconds,[hashtable]$Extra=@{}){
    Guard
    $psi=[Diagnostics.ProcessStartInfo]::new();$psi.FileName=$Exe
    $psi.Arguments=(@(foreach($a in $Arguments){Need ($a -notmatch '["\x00-\x1f]') 'Unsafe process argument';'"'+($a -replace '(\\+)$','$1$1')+'"'}) -join ' ')
    $psi.WorkingDirectory=$root;$psi.UseShellExecute=$false;$psi.CreateNoWindow=$true;$psi.RedirectStandardOutput=$true;$psi.RedirectStandardError=$true
    $psi.StandardOutputEncoding=$utf8;$psi.StandardErrorEncoding=$utf8;$psi.EnvironmentVariables.Clear()
    foreach($n in @('SystemRoot','WINDIR','SystemDrive','ComSpec','ProgramFiles','ProgramFiles(x86)','ProgramW6432','ProgramData','OS','PROCESSOR_ARCHITECTURE','NUMBER_OF_PROCESSORS')){
        $v=[Environment]::GetEnvironmentVariable($n);if($v){$psi.EnvironmentVariables[$n]=$v}
    }
    $child=@{PATH=(Join-Path $env:SystemRoot 'System32')+';'+$env:SystemRoot;TEMP=(Join-Path $root 'tmp');TMP=(Join-Path $root 'tmp');HOME=(Join-Path $root 'home');USERPROFILE=(Join-Path $root 'home');LOCALAPPDATA=(Join-Path $root 'home');APPDATA=(Join-Path $root 'home');CARGO_NET_OFFLINE='true'}
    foreach($k in $child.Keys){$psi.EnvironmentVariables[$k]=$child[$k]}
    foreach($k in $Extra.Keys){$psi.EnvironmentVariables[$k]=$Extra[$k]}
    $proc=[Diagnostics.Process]::new();$proc.StartInfo=$psi;$started=$false
    try {
        Need ($proc.Start()) 'Child start failed';$started=$true
        $out=$proc.StandardOutput.ReadToEndAsync();$err=$proc.StandardError.ReadToEndAsync()
        $time=[Diagnostics.Stopwatch]::StartNew()
        while(-not $proc.WaitForExit(500)){Guard;Need ($time.Elapsed.TotalSeconds -lt $Seconds) 'Exact child timeout'}
        Need ($out.Wait(5000) -and $err.Wait(5000)) 'Child output timeout'
        $stdout=$out.Result;$stderr=$err.Result
        Need ($stdout.Length -le 6000000 -and $stderr.Length -le 2000000) 'Child output budget'
        [IO.File]::WriteAllText((Join-Path $root ('logs\'+$Tag+'.stdout.txt')),$stdout,$utf8)
        [IO.File]::WriteAllText((Join-Path $root ('logs\'+$Tag+'.stderr.txt')),$stderr,$utf8)
        Need ($proc.ExitCode -eq 0) ('Child failed: '+$Tag+' exit '+$proc.ExitCode)
        Write-Host ('W2_CURL_STEP_PASS '+$Tag)
        return $stdout
    }finally{
        if($started -and -not $proc.HasExited){try{$proc.Kill();[void]$proc.WaitForExit(3000)}catch{}}
        $proc.Dispose()
    }
}
try {
    $inputs=@(
        @{Name='curl-8.24.0.tar.xz';Hash=$pin.source.sha256;Bytes=3043492},
        @{Name='windows-native-curl-pin.json';Hash=$PinSHA256.ToLowerInvariant();Bytes=(Get-Item -LiteralPath $pinSource).Length},
        @{Name='macos_http.c';Hash=$ShimSHA256.ToLowerInvariant();Bytes=(Get-Item -LiteralPath (Join-Path $InputDirectory 'macos_http.c')).Length},
        @{Name='w2-native-curl-abi-probe.rs';Hash=$ProbeSHA256.ToLowerInvariant();Bytes=(Get-Item -LiteralPath (Join-Path $InputDirectory 'w2-native-curl-abi-probe.rs')).Length}
    )
    foreach($f in $inputs){
        $src=Join-Path $InputDirectory $f.Name;$x=Get-Item -LiteralPath $src -Force
        Need (-not $x.PSIsContainer -and ($x.Attributes -band [IO.FileAttributes]::ReparsePoint) -eq 0 -and $x.Length -eq $f.Bytes -and (Sha $src) -ceq $f.Hash) 'Exact source input changed'
        $dst=Join-Path $root $f.Name;[IO.File]::Copy($src,$dst,$false)
        Need ((Sha $dst) -ceq $f.Hash) 'Local source copy mismatch'
    }
    $tar=Join-Path $env:SystemRoot 'System32\tar.exe';$archive=Join-Path $root 'curl-8.24.0.tar.xz'
    $names=@((Run 'archive-list' $tar @('-tf',$archive) 35) -split '\r?\n'|Where-Object{$_})
    $verbose=@((Run 'archive-types' $tar @('--numeric-owner','-tvf',$archive) 35) -split '\r?\n'|Where-Object{$_})
    Need ($names.Count -eq 4612 -and $verbose.Count -eq 4612) 'Reviewed archive member count'
    $seen=@{};$total=0L;$files=0;$dirs=0
    for($i=0;$i -lt $names.Count;$i++){
        $n=$names[$i].TrimEnd('/')
        Need ($n -ceq 'curl-8.24.0' -or $n.StartsWith('curl-8.24.0/')) 'Archive root mismatch'
        Need (-not $seen.ContainsKey($n) -and $n -notmatch '[\\:*?"<>|\x00-\x1f]') 'Unsafe/duplicate archive path'
        $seen[$n]=$true
        foreach($s in ($n -split '/')){Need ($s -ne '' -and $s -ne '.' -and $s -ne '..' -and $s -notmatch '[. ]$' -and $s -notmatch '^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\.|$)') 'Unsafe archive segment'}
        $m=[regex]::Match($verbose[$i],'^([d-])[rwxstST-]{9}\s+\d+\s+\d+\s+\d+\s+(\d+)\s+')
        Need $m.Success 'Archive member type'
        if($m.Groups[1].Value -eq 'd'){$dirs++}else{$files++;$total+=[int64]$m.Groups[2].Value}
    }
    Need ($files -eq 4574 -and $dirs -eq 38 -and $total -eq 22659349) 'Exact archive inventory'
    $null=Run 'archive-extract' $tar @('-xf',$archive,'-C',(Join-Path $root 'source')) 60
    $srcroot=Join-Path $root 'source\curl-8.24.0';$build=Join-Path $root 'build';$prefix=Join-Path $root 'prefix'
    Need ((Sha (Join-Path $srcroot 'CMakeLists.txt')) -ceq 'aa383aa1ba1b4b9a8d734ea7ced9a1f2763e0968f097046dabf5941a1cf4a08a') 'Exact signed CMake source'
    $vw=Join-Path ([Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) 'Microsoft Visual Studio\Installer\vswhere.exe'
    $instances=(Run 'vswhere' $vw @('-nologo','-all','-products','*','-format','json','-utf8') 20)|ConvertFrom-Json
    $vis=@(foreach($i in $instances){if(Test-Path -LiteralPath (Join-Path $i.installationPath 'VC\Tools\MSVC\14.44.35207\bin\HostARM64\x64\cl.exe') -PathType Leaf){$i.installationPath}})
    Need ($vis.Count -eq 1) 'Exact assessed Visual Studio instance'
    $vs=$vis[0];$vc=Join-Path $vs 'VC\Tools\MSVC\14.44.35207';$vcbin=Join-Path $vc 'bin\HostARM64\x64'
    $kits=(Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -Name KitsRoot10).KitsRoot10
    $sdkbin=Join-Path $kits 'bin\10.0.26100.0\arm64'
    $tools=@{
        cmake=@{Path=(Join-Path $vs 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe');SHA='6fe2e6431b45cf32b9b2f3e50a8efae046a2366eb34d0fb36da027cf56102aec'}
        ninja=@{Path=(Join-Path $vs 'Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja\ninja.exe');SHA='ff29bcb5f547174bae6b73c84278cce9b674e8ebc2f3c3926ab21030b33f34b8'}
        cl=@{Path=(Join-Path $vcbin 'cl.exe');SHA='71b5252c224dc8729b7db863dde63ecff9d873a430799c51a6e371adb9015fa8'}
        link=@{Path=(Join-Path $vcbin 'link.exe');SHA='9ddb99a5b2f6739701585a1c3228315b3180093814fd54c9d2d7b82a55f2134e'}
        lib=@{Path=(Join-Path $vcbin 'lib.exe');SHA='1fb20195a9ac6deee2aace5d0f175210ba1d2bc0e2be798145ef2f7da87f20df'}
        dumpbin=@{Path=(Join-Path $vcbin 'dumpbin.exe');SHA='4e577ce3b19244817c8927859de769764be88049f11de8ac664ccaaaa2084809'}
        mt=@{Path=(Join-Path $sdkbin 'mt.exe');SHA='e6b485f294d7ae23ad3b00d13bd38b4d3f85d3b4489ff5bd4092672263321f66'}
        rc=@{Path=(Join-Path $sdkbin 'rc.exe');SHA='49cb21bf37cbcb6b4212b002d31bbc5b33a50cee0dd2fdfb1b7b6814ee62b5f5'}
    }
    foreach($n in $tools.Keys){Need ((Sha $tools[$n].Path) -ceq $tools[$n].SHA) ('Assessed tool changed: '+$n)}
    $libdirs=@((Join-Path $vc 'lib\x64'),(Join-Path $kits 'Lib\10.0.26100.0\um\x64'),(Join-Path $kits 'Lib\10.0.26100.0\ucrt\x64'))
    $incdirs=@((Join-Path $vc 'include'),(Join-Path $kits 'Include\10.0.26100.0\um'),(Join-Path $kits 'Include\10.0.26100.0\shared'),(Join-Path $kits 'Include\10.0.26100.0\ucrt'))
    foreach($d in ($libdirs+$incdirs)){Need (Test-Path -LiteralPath $d -PathType Container) 'Exact SDK folder missing'}
    $child=@{PATH=(@($vcbin,$sdkbin,(Split-Path -Parent $tools.cmake.Path),(Split-Path -Parent $tools.ninja.Path),(Join-Path $env:SystemRoot 'System32'),$env:SystemRoot) -join ';');LIB=($libdirs -join ';');INCLUDE=($incdirs -join ';')}
    $configureArgs=@('-S',(CMakePath $srcroot),'-B',(CMakePath $build),'-G','Ninja','-DCMAKE_BUILD_TYPE=Release',('-DCMAKE_MAKE_PROGRAM='+(CMakePath $tools.ninja.Path)),('-DCMAKE_C_COMPILER='+(CMakePath $tools.cl.Path)),('-DCMAKE_LINKER='+(CMakePath $tools.link.Path)),('-DCMAKE_AR='+(CMakePath $tools.lib.Path)),('-DCMAKE_RC_COMPILER='+(CMakePath $tools.rc.Path)),('-DCMAKE_MT='+(CMakePath $tools.mt.Path)),'-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreadedDLL',('-DCMAKE_INSTALL_PREFIX='+(CMakePath $prefix)),'-DCMAKE_FIND_USE_PACKAGE_REGISTRY=OFF','-DCMAKE_FIND_USE_SYSTEM_PACKAGE_REGISTRY=OFF')
    foreach($op in $pin.profile.options.PSObject.Properties){$configureArgs+=('-D'+$op.Name+'='+$op.Value)}
    $null=Run 'configure' $tools.cmake.Path $configureArgs 120 $child
    $cache=Get-Content -LiteralPath (Join-Path $build 'CMakeCache.txt') -Raw
    foreach($op in $pin.profile.options.PSObject.Properties){
        Need ($cache -match ('(?m)^'+[regex]::Escape($op.Name)+':[A-Z_]+='+[regex]::Escape([string]$op.Value)+'\r?$')) ('CMake pin not applied: '+$op.Name)
    }
    $config=Get-Content -LiteralPath (Join-Path $build 'lib\curl_config.h') -Raw
    foreach($name in @('USE_SCHANNEL','CURL_DISABLE_PROXY','CURL_DISABLE_NETRC','CURL_DISABLE_HTTP_AUTH','CURL_DISABLE_COOKIES','CURL_DISABLE_DOH')){
        Need ($config -match ('(?m)^#define '+$name+' 1\r?$')) ('Required compiled option: '+$name)
    }
    Need ($config -notmatch '(?m)^#define (USE_OPENSSL|USE_GNUTLS|USE_WOLFSSL|USE_MBEDTLS|USE_RUSTLS|USE_NGHTTP2|USE_NGTCP2) 1\r?$') 'Unexpected alternate backend'
    $null=Run 'static-build' $tools.cmake.Path @('--build',(CMakePath $build),'--target','libcurl_static','--parallel','1') 570 $child
    $null=Run 'owned-install-prefix' $tools.cmake.Path @('--install',(CMakePath $build),'--prefix',(CMakePath $prefix)) 45 $child
    $inc=Join-Path $prefix 'include';$headers=Join-Path $inc 'curl'
    $seenHeaders=@(Get-ChildItem -LiteralPath $headers -Force)
    Need ($seenHeaders.Count -eq @($pin.headers.PSObject.Properties).Count) 'Public header count mismatch'
    foreach($h in $pin.headers.PSObject.Properties){
        $p=Join-Path $headers $h.Name;$x=Get-Item -LiteralPath $p -Force
        Need (-not $x.PSIsContainer -and ($x.Attributes -band [IO.FileAttributes]::ReparsePoint) -eq 0 -and $x.Length -eq $h.Value.bytes -and (Sha $p) -ceq $h.Value.sha256) 'Public header digest mismatch'
    }
    $libdir=Join-Path $prefix 'lib';$curlLib=Join-Path $libdir 'libcurl.lib'
    Need (Test-Path -LiteralPath $curlLib -PathType Leaf) 'Exact static archive absent'
    Need (@(Get-ChildItem -LiteralPath $prefix -Recurse -File -Filter '*.dll').Count -eq 0) 'Unexpected dynamic libcurl'
    $archiveHeaders=Run 'coff-archive-headers' $tools.dumpbin.Path @('/headers',$curlLib) 35 $child
    $machines=@([regex]::Matches($archiveHeaders,'(?im)^\s*([0-9a-f]+) machine \([^\r\n]+\)')|ForEach-Object{$_.Groups[1].Value.ToUpperInvariant()})
    Need ($machines.Count -gt 0 -and @($machines|Where-Object{$_ -ne '8664'}).Count -eq 0) 'Static library has a non-AMD64 object'
    $obj=Join-Path $root 'probe\shim.obj';$shimLib=Join-Path $root 'probe\movieparty_direct_http.lib'
    $null=Run 'actual-shim-c' $tools.cl.Path @('/nologo','/c','/std:c11','/MD','/W4','/WX','/DCURL_STATICLIB','/DMP_WINDOWS_MINIMAL_CURL','/DWIN32_LEAN_AND_MEAN','/D_WIN32_WINNT=0x0A00',('/I'+$inc),('/Fo'+$obj),(Join-Path $root 'macos_http.c')) 50 $child
    $null=Run 'actual-shim-archive' $tools.lib.Path @('/nologo',('/OUT:'+$shimLib),$obj) 20 $child
    $exe=Join-Path $root 'probe\w2-abi.exe';$rsp=Join-Path $root 'probe\rust-arguments.rsp'
    $rustargs=@('--edition=2021','--test','--target=x86_64-pc-windows-msvc','-C','debuginfo=0','-C',('linker='+$tools.link.Path),'-L',('native='+(Join-Path $root 'probe')),'-L',('native='+$libdir),'-l','static=movieparty_direct_http','-l','static=libcurl')
    foreach($n in $pin.profile.systemLibraries){$rustargs+=@('-l',[string]$n)}
    $rustargs+=@('-o',$exe,(Join-Path $root 'w2-native-curl-abi-probe.rs'))
    [IO.File]::WriteAllLines($rsp,$rustargs,$utf8)
    $null=Run 'actual-rust-abi-link' $rust @('@'+$rsp) 70 $child
    $pe=Run 'probe-pe' $tools.dumpbin.Path @('/headers',$exe) 20 $child
    Need ($pe -match '(?im)^\s*8664 machine \(x64\)') 'Expected AMD64 PE'
    $deps=Run 'probe-imports' $tools.dumpbin.Path @('/dependents',$exe) 20 $child
    Need ($deps -notmatch '(?i)\blibcurl[^\r\n]*\.dll') 'Unexpected DLL-linked libcurl'
    $list=Run 'abi-test-list' $exe @('--list') 15 $child
    Need ($list -match 'exact_native_abi_active_idle_cancellation_returns_bounded: test' -and $list -match 'exact_native_abi_pool_connection_reuse_and_preconnect_pin: test' -and $list -match '2 tests, 0 benchmarks') 'Exact ABI test registration'
    $test=Run 'actual-owned-abi-loopback' $exe @('--nocapture','--test-threads=1') 50 $child
    Need ($test -match 'W2_ABI_POOL ids=0/0/1/0/2 forbidden_preconnect=0' -and $test -match 'W2_ABI_CANCEL actual_ms=[0-9]+' -and $test -match '2 passed; 0 failed; 0 ignored') 'Native test failure'
    $result=[ordered]@{Status='W2_STATIC_SCHANNEL_ABI_CANDIDATE_PASS';Root=$root;Prefix=$prefix;LibrarySHA256=(Sha $curlLib);LibraryBytes=(Get-Item -LiteralPath $curlLib).Length;HeaderFiles=$seenHeaders.Count;ObjectMachines=$machines.Count;SourceSHA256=$pin.source.sha256;PinSHA256=$PinSHA256;ShimSHA256=$ShimSHA256;ProbeSHA256=$ProbeSHA256;ProbePE_SHA256=(Sha $exe);TestOutput=$test;GuestNativeX64Hardware=$false;ProductBuild=$false;ProductTest=$false;ReleaseEnabled=$false;TLSPositiveAcceptance=$false}
    $json=$result|ConvertTo-Json -Depth 5 -Compress
    [IO.File]::WriteAllText((Join-Path $root 'receipt.json'),$json,$utf8)
    Write-Output $json
}catch{
    Write-Host ('W2_STATIC_CURL_INCOMPLETE '+$root+' '+$_.Exception.Message)
    throw
}
