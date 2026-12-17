<#
Packages a portable release directory into dist\TransLay\:
  - translay.exe
  - translay_bergamot.dll
  - VC++ runtime DLLs (msvcp140.dll, msvcp140_1.dll, vcruntime140_1.dll, vcruntime140.dll)
  - models\ppocrv5\{det.onnx, rec.onnx, dict.txt}
  - models\bergamot\enzh\{model, lex, srcvocab, trgvocab, config.yml}
  - THIRD_PARTY_LICENSES.txt

Usage:
  powershell -NoProfile -ExecutionPolicy Bypass -File tools\package.ps1
  ... -SkipBuild
#>
param([switch]$SkipBuild)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

if (-not $SkipBuild) {
    Write-Output 'building translay --release...'
    & cargo build --release -p translay
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
}

$exe = Join-Path $root 'target\release\translay.exe'
$mtDll = Join-Path $root 'deps\bin\translay_bergamot.dll'
$ocrSrc = Join-Path $root 'models\ppocrv5'
$mtSrc = Join-Path $root 'models\bergamot\enzh'

foreach ($req in @($exe, $mtDll, $ocrSrc, $mtSrc)) {
    if (-not (Test-Path $req)) { throw "missing required asset: $req" }
}

function Find-VcRedistDll($name) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path $vswhere) {
        $vs = & $vswhere -latest -products * -property installationPath 2>$null
        if ($vs) {
            $redist = Join-Path $vs 'VC\Redist\MSVC'
            if (Test-Path $redist) {
                $found = Get-ChildItem -Path $redist -Recurse -Filter $name -ErrorAction SilentlyContinue |
                    Where-Object { $_.FullName -match '\\x64\\Microsoft\.VC.*CRT\\' } |
                    Select-Object -First 1
                if ($found) { return $found.FullName }
            }
        }
    }
    $sys = Join-Path $env:SystemRoot "System32\$name"
    if (Test-Path $sys) { return $sys }
    throw "VC++ runtime DLL not found: $name"
}

$dist = Join-Path $root 'dist\TransLay'
if (Test-Path $dist) {
    Remove-Item -Recurse -Force $dist
}
$ocrDst = Join-Path $dist 'models\ppocrv5'
$mtDst = Join-Path $dist 'models\bergamot\enzh'
New-Item -ItemType Directory -Force $dist, $ocrDst, $mtDst | Out-Null

Copy-Item $exe $dist -Force
Copy-Item $mtDll $dist -Force

foreach ($dllName in @('msvcp140.dll', 'msvcp140_1.dll', 'vcruntime140_1.dll', 'vcruntime140.dll')) {
    $dllPath = Find-VcRedistDll $dllName
    Copy-Item $dllPath (Join-Path $dist $dllName) -Force
}

foreach ($f in @('det.onnx', 'rec.onnx', 'dict.txt')) {
    $p = Join-Path $ocrSrc $f
    if (-not (Test-Path $p)) { throw "missing OCR file: $p" }
    Copy-Item $p $ocrDst -Force
}

foreach ($f in @(
    'model.enzh.intgemm.alphas.bin',
    'lex.50.50.enzh.s2t.bin',
    'srcvocab.enzh.spm',
    'trgvocab.enzh.spm',
    'config.yml'
)) {
    $p = Join-Path $mtSrc $f
    if (-not (Test-Path $p)) { throw "missing Bergamot file: $p" }
    Copy-Item $p $mtDst -Force
}

$licenses = @'
TransLay Third-Party Licenses
=============================

1. PP-OCRv5 Mobile Inference Models (models/ppocrv5/{det,rec}.onnx, dict.txt)
   Source: PaddleX official inference models (PP-OCRv5_mobile_det / PP-OCRv5_mobile_rec)
   License: Apache License 2.0

2. ONNX Runtime (statically linked into translay.exe via ort crate)
   Source: Microsoft ONNX Runtime 1.31
   License: MIT License

3. Bergamot Translator / mozilla/translations (translay_bergamot.dll)
   Source: https://github.com/mozilla/translations (commit 69c16b73f5e907466799d79e14b8df2241479c41, inference/)
   License: Mozilla Public License 2.0 (MPL-2.0)

4. Firefox Translations en-zh Model 2.2 (models/bergamot/enzh/*)
   Source: Mozilla Firefox Remote Settings / mozilla/firefox-translations-models
   License: Mozilla Public License 2.0 (MPL-2.0)

5. Bergamot Transitive C++ Dependencies
   - marian, intgemm: MIT License
   - ruy, sentencepiece, ssplit-cpp: Apache License 2.0
   - PCRE2, cpuinfo: BSD License

6. Microsoft Visual C++ Redistributable Runtime DLLs
   msvcp140.dll, msvcp140_1.dll, vcruntime140_1.dll, vcruntime140.dll
'@
$ascii = New-Object System.Text.ASCIIEncoding
[IO.File]::WriteAllText((Join-Path $dist 'THIRD_PARTY_LICENSES.txt'), ($licenses -replace "`r?`n", "`r`n"), $ascii)

Write-Output "=== Packaged files in $dist ==="
$all = Get-ChildItem -Path $dist -Recurse -File | Sort-Object FullName
$totalBytes = 0L
foreach ($file in $all) {
    $rel = $file.FullName.Substring($dist.Length + 1)
    $mb = $file.Length / 1MB
    $totalBytes += $file.Length
    Write-Output ("{0,-50} {1,10:N0} B  ({2,6:N2} MiB)" -f $rel, $file.Length, $mb)
}
Write-Output ("TOTAL: {0:N0} B ({1:N2} MiB / {2:N2} MB)" -f $totalBytes, ($totalBytes / 1MB), ($totalBytes / 1000000.0))
