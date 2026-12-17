<#
Builds translay_bergamot.dll (C API over Bergamot, see crates\mt\cpp) into deps\bin.

Sources are not in git. The script puts them under deps\ (git-ignored):
  deps\translations      mozilla/translations at a pinned commit, sparse checkout of inference\
                         plus the submodules Bergamot needs
  deps\pcre2-10.39       PCRE2 source (2.3 MB, SHA-256 checked), needed by the sentence splitter
  deps\build\            PCRE2 and Bergamot build trees
  deps\bin\              translay_bergamot.dll and .pdb

Build choices (see research\RESEARCH.md, section 4):
  - MSVC + Ninja from Visual Studio Build Tools (found with vswhere).
  - CPU sgemm via ruy (no MKL / OpenBLAS); int8 GEMM via intgemm. /arch:AVX2, static CRT (/MT).
  - Our DLL target is injected into the upstream CMake project with
    CMAKE_PROJECT_bergamot_translator_INCLUDE (crates\mt\cpp\inject.cmake).
  - After checkout, one upstream file is patched: marian tensor_allocator.h,
    the non-WASM GROW step (-GrowMB, in megabytes). Reapplied every run so a
    fresh checkout stays patched. No other upstream file is modified.
  - _CL_=/WX- : upstream builds marian with /W4 /WX, and ruy headers trip MSVC warnings.

Usage:
  powershell -NoProfile -ExecutionPolicy Bypass -File tools\build-bergamot.ps1
  ... -Reconfigure     # rerun CMake configure even if the build tree exists
  ... -GrowMB 1        # workspace growth step in MB (non-WASM). Default 1 is the measured choice.
#>
param(
    [switch]$Reconfigure,
    [int]$GrowMB = 1
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if ($GrowMB -lt 1) { throw "GrowMB must be an integer >= 1 (got $GrowMB)" }
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Commit = '69c16b73f5e907466799d79e14b8df2241479c41'   # mozilla/translations main, 2026-11-18
$PcreVersion = '10.39'                                  # the version ssplit-cpp pins
$PcreSha = '0781bd2536ef5279b1943471fdcdbd9961a2845e1d2c9ad849b9bd98ba1a9bd4'
$Submodules = @(
    'inference/3rd_party/ssplit-cpp',
    'inference/marian-fork/src/3rd_party/sentencepiece',
    'inference/marian-fork/src/3rd_party/intgemm',
    'inference/marian-fork/src/3rd_party/ruy'
)

$root = Split-Path -Parent $PSScriptRoot
$deps = Join-Path $root 'deps'
$src = Join-Path $deps 'translations'
$inference = Join-Path $src 'inference'
$pcreSrc = Join-Path $deps "pcre2-$PcreVersion"
$build = Join-Path $deps 'build'
$pcreBuild = Join-Path $build 'pcre2-build'
$pcreInstall = Join-Path $build 'pcre2'
$bergamotBuild = Join-Path $build 'bergamot'
$bin = Join-Path $deps 'bin'
$inject = (Join-Path $root 'crates\mt\cpp\inject.cmake') -replace '\\', '/'

function Invoke-Native {
    param([string]$Exe, [string[]]$Arguments)
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Exe failed with exit code $LASTEXITCODE" }
}

# marian reserves workspace in GROW-sized steps. The native default is 128MB,
# which commits far more than the working set uses. WASM already uses 1MB.
function Update-TensorAllocatorGrow {
    param([int]$StepMB)
    if ($StepMB -lt 1) { throw "GrowMB must be an integer >= 1 (got $StepMB)" }
    $header = Join-Path $inference 'marian-fork\src\tensors\tensor_allocator.h'
    if (-not (Test-Path $header)) { throw "tensor_allocator.h not found: $header" }
    $text = [IO.File]::ReadAllText($header)

    $wasmRe = [regex]::new('(?m)^[ \t]*const size_t GROW = MBYTE;\r?$')
    $wasmCount = $wasmRe.Matches($text).Count
    if ($wasmCount -ne 1) {
        throw "expected exactly one WASM GROW line in tensor_allocator.h, found $wasmCount"
    }

    $growRe = [regex]::new('(?m)^([ \t]*)const size_t GROW = (?:CHUNK|\d+) \* MBYTE;(?: // TransLay patch)?[ \t]*\r?$')
    $growMatches = $growRe.Matches($text)
    if ($growMatches.Count -ne 1) {
        throw "expected exactly one non-WASM GROW line in tensor_allocator.h, found $($growMatches.Count)"
    }
    $grow = $growMatches[0]
    $cr = ''
    if ($grow.Value.EndsWith("`r")) { $cr = "`r" }
    $newGrow = $grow.Groups[1].Value + "const size_t GROW = $StepMB * MBYTE; // TransLay patch" + $cr
    $text2 = $text.Remove($grow.Index, $grow.Length).Insert($grow.Index, $newGrow)

    $logRe = [regex]::new('mult \* (?:CHUNK|\d+|\(GROW / MBYTE\))')
    $logMatches = $logRe.Matches($text2)
    if ($logMatches.Count -ne 1) {
        throw "expected exactly one reserve() MB factor in tensor_allocator.h, found $($logMatches.Count)"
    }
    $newLog = 'mult * (GROW / MBYTE)'
    $text3 = $text2.Remove($logMatches[0].Index, $logMatches[0].Length).Insert($logMatches[0].Index, $newLog)

    $wantGrow = [regex]::new("(?m)^[ \t]*const size_t GROW = $StepMB \* MBYTE; // TransLay patch\r?$")
    if ($wantGrow.Matches($text3).Count -ne 1) {
        throw "GROW line was not updated to $StepMB MB"
    }
    if ($wasmRe.Matches($text3).Count -ne 1) {
        throw "WASM GROW line changed; refusing to write tensor_allocator.h"
    }
    $logAfter = $logRe.Matches($text3)
    if ($logAfter.Count -ne 1 -or $logAfter[0].Value -ne $newLog) {
        throw "reserve() log factor was not updated to GROW / MBYTE"
    }

    if ($text3 -eq $text) {
        Write-Output "tensor_allocator.h already has GROW = $StepMB MB"
        $script:GrowHeaderChanged = $false
        return
    }
    $utf8 = New-Object System.Text.UTF8Encoding $false
    [IO.File]::WriteAllText($header, $text3, $utf8)
    $script:GrowHeaderChanged = $true
    Write-Output "patched tensor_allocator.h GROW = $StepMB MB"
}

# Header deps are not in the ninja log: rules.ninja recorded a localized
# showIncludes prefix, while this script sets VSLANG=1033 (English). Ninja then
# stores zero deps and will not rebuild after this header changes. Drop the
# objects that inline GROW so the patched value is actually compiled.
function Remove-StaleGrowObjects {
    $roots = @(
        (Join-Path $bergamotBuild 'marian-fork\src\CMakeFiles\marian.dir'),
        (Join-Path $bergamotBuild 'src\translator\CMakeFiles\bergamot-translator-source.dir'),
        (Join-Path $bergamotBuild 'CMakeFiles\translay_bergamot.dir')
    )
    $n = 0
    foreach ($root in $roots) {
        if (-not (Test-Path $root)) { continue }
        Get-ChildItem $root -Recurse -Filter *.obj | ForEach-Object {
            Remove-Item $_.FullName -Force
            $n++
        }
    }
    Write-Output "removed $n object files so ninja recompiles the patched allocator"
}

# --- Visual Studio environment (cl, link, cmake, ninja) ---
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path $vswhere)) { throw 'vswhere.exe not found. Install Visual Studio Build Tools with the C++ workload.' }
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { throw 'No Visual Studio with the C++ x64 tools found.' }
$vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvars64.bat'
Write-Output "using $vcvars"
$envDump = & cmd.exe /c "`"$vcvars`" >nul && set"
if ($LASTEXITCODE -ne 0) { throw 'vcvars64.bat failed' }
foreach ($line in $envDump) {
    $i = $line.IndexOf('=')
    if ($i -gt 0) { Set-Item -Path ("env:" + $line.Substring(0, $i)) -Value $line.Substring($i + 1) }
}
$env:VSLANG = '1033'   # English compiler messages; the console code page mangles localized ones
foreach ($tool in @('cl', 'cmake', 'ninja', 'git')) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "$tool not found on PATH" }
}

New-Item -ItemType Directory -Force $deps, $build, $bin | Out-Null

# --- Sources ---
if (-not (Test-Path (Join-Path $src '.git'))) {
    Write-Output 'cloning mozilla/translations (sparse: inference)'
    Invoke-Native git @('clone', '--filter=blob:none', '--no-checkout', 'https://github.com/mozilla/translations.git', $src)
    Invoke-Native git @('-C', $src, 'sparse-checkout', 'set', 'inference')
    Invoke-Native git @('-C', $src, '-c', 'advice.detachedHead=false', 'checkout', '-f', $Commit)
}
$head = (& git -C $src rev-parse HEAD)
if ($head -ne $Commit) {
    Invoke-Native git @('-C', $src, 'fetch', 'origin', $Commit)
    Invoke-Native git @('-C', $src, '-c', 'advice.detachedHead=false', 'checkout', '-f', $Commit)
}
# marian-fork\CMakeLists.txt runs "git submodule update --init --recursive" on every configure, which
# would clone every submodule of the repository (training tools, emsdk, CUDA libs, hundreds of MB).
# Mark only the ones we need as active, so that call has nothing to do.
& git -C $src config --unset-all submodule.active
foreach ($m in $Submodules) { Invoke-Native git @('-C', $src, 'config', '--add', 'submodule.active', $m) }
Invoke-Native git (@('-C', $src, 'submodule', 'update', '--init', '--depth', '50') + $Submodules)
$ruy = Join-Path $inference 'marian-fork\src\3rd_party\ruy'
Invoke-Native git @('-C', $ruy, 'config', 'submodule.active', 'third_party/cpuinfo')
Invoke-Native git @('-C', $ruy, 'submodule', 'update', '--init', '--depth', '50', 'third_party/cpuinfo')

$script:GrowHeaderChanged = $false
Update-TensorAllocatorGrow -StepMB $GrowMB

if (-not (Test-Path (Join-Path $pcreSrc 'CMakeLists.txt'))) {
    $tgz = Join-Path $deps "pcre2-$PcreVersion.tar.gz"
    Write-Output "downloading pcre2-$PcreVersion"
    Invoke-WebRequest -Uri "https://github.com/PCRE2Project/pcre2/releases/download/pcre2-$PcreVersion/pcre2-$PcreVersion.tar.gz" -OutFile $tgz -UseBasicParsing
    if ((Get-FileHash -Algorithm SHA256 $tgz).Hash.ToLower() -ne $PcreSha) { throw "SHA-256 mismatch for $tgz" }
    Invoke-Native "$env:SystemRoot\System32\tar.exe" @('-xzf', $tgz, '-C', $deps)
    Remove-Item $tgz
}

# --- PCRE2: static, Release, static CRT ---
$pcreLib = Join-Path $pcreInstall 'lib\pcre2-8-static.lib'
if (-not (Test-Path $pcreLib)) {
    Invoke-Native cmake @('-G', 'Ninja', '-S', $pcreSrc, '-B', $pcreBuild, '-DCMAKE_BUILD_TYPE=Release',
        '-DBUILD_SHARED_LIBS=OFF', '-DPCRE2_SUPPORT_JIT=ON', '-DPCRE2_BUILD_PCRE2GREP=OFF', '-DPCRE2_BUILD_TESTS=OFF',
        '-DCMAKE_POLICY_DEFAULT_CMP0091=NEW', '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded',
        "-DCMAKE_INSTALL_PREFIX=$pcreInstall")
    Invoke-Native cmake @('--build', $pcreBuild, '--target', 'install')
}

# --- Bergamot + translay_bergamot.dll ---
$env:_CL_ = '/WX- /DPCRE2_STATIC /utf-8'
if ($Reconfigure -or -not (Test-Path (Join-Path $bergamotBuild 'build.ninja'))) {
    Invoke-Native cmake @('-G', 'Ninja', '-S', $inference, '-B', $bergamotBuild, '-DCMAKE_BUILD_TYPE=Release',
        '-DGIT_SUBMODULE=OFF', '-DCOMPILE_CUDA=OFF', '-DUSE_MKL=OFF', '-DUSE_RUY=ON', '-DUSE_RUY_SGEMM=ON',
        '-DUSE_FBGEMM=OFF', '-DUSE_NCCL=OFF', '-DUSE_DOXYGEN=OFF', '-DCOMPILE_LIBRARY_ONLY=ON',
        '-DCOMPILE_UNIT_TESTS=OFF', '-DCOMPILE_TESTS=OFF', '-DBUILD_ARCH=native',
        '-DSSPLIT_USE_INTERNAL_PCRE2=OFF', ("-DPCRE2_LIBRARIES=" + ($pcreLib -replace '\\', '/')),
        ("-DPCRE2_INCLUDE_DIRS=" + ((Join-Path $pcreInstall 'include') -replace '\\', '/')),
        '-DCMAKE_C_FLAGS_RELEASE=/MT /O2 /DNDEBUG', '-DCPUINFO_RUNTIME_TYPE=static',
        "-DCMAKE_PROJECT_bergamot_translator_INCLUDE=$inject")
}
if ($script:GrowHeaderChanged) { Remove-StaleGrowObjects }
Invoke-Native ninja @('-C', $bergamotBuild, 'translay_bergamot')

foreach ($f in @('translay_bergamot.dll', 'translay_bergamot.pdb')) {
    Copy-Item (Join-Path $bergamotBuild $f) (Join-Path $bin $f) -Force
}
$dll = Get-Item (Join-Path $bin 'translay_bergamot.dll')
Write-Output ("ok {0} ({1:N1} MB)" -f $dll.FullName, ($dll.Length / 1MB))
