<#
Puts the models into models\ (not in git) and checks their SHA-256:
  models\ppocrv5\         PP-OCRv5 det.onnx, rec.onnx, dict.txt. PaddleX official inference models
                           (Apache-2.0), see crates\ocr\README.md.
  models\bergamot\enzh\   Firefox Translations English -> Simplified Chinese model 2.2 (MPL-2.0), downloaded
                           from Mozilla's Remote Settings CDN (about 52 MB), plus config.yml. See crates\mt\README.md.

Usage:
  powershell -NoProfile -ExecutionPolicy Bypass -File tools\fetch-models.ps1
      downloads the two tar files (about 21 MB) from paddle-model-ecology.bj.bcebos.com
  ... -Source D:\Code\MiniTranslate\ocr
      uses local det.tar / rec.tar (or the original tar names) instead of downloading
Needs Windows tar.exe (System32, Windows 10+; not the GNU tar from Git) and Node (for the dictionary).
#>
param([string]$Source)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$root = Split-Path -Parent $PSScriptRoot
$dst = Join-Path $root 'models\ppocrv5'
$base = 'https://paddle-model-ecology.bj.bcebos.com/paddlex/official_inference_model/paddle3.0.0/'
$items = @(
    @{ Kind = 'det'; Tar = 'PP-OCRv5_mobile_det_onnx_infer.tar'; Out = 'det.onnx'; Sha = 'a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d' },
    @{ Kind = 'rec'; Tar = 'PP-OCRv5_mobile_rec_onnx_infer.tar'; Out = 'rec.onnx'; Sha = 'da72dc72ca4dc220df0dfde68c1dedc31c58d3e76a25871122e5056227d50092' }
)
$dictSha = 'd1979e9f794c464c0d2e0b70a7fe14dd978e9dc644c0e71f14158cdf8342af1b'

function Test-Sha($path, $sha) {
    (Test-Path $path) -and ((Get-FileHash -Algorithm SHA256 $path).Hash.ToLower() -eq $sha)
}

$ocrReady = (Test-Sha (Join-Path $dst 'det.onnx') $items[0].Sha) -and (Test-Sha (Join-Path $dst 'rec.onnx') $items[1].Sha) -and (Test-Sha (Join-Path $dst 'dict.txt') $dictSha)
if ($ocrReady) {
    Write-Output "OCR models already in place: $dst"
} else {
New-Item -ItemType Directory -Force $dst | Out-Null
$tmp = Join-Path ([IO.Path]::GetTempPath()) ('translay-models-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $tmp | Out-Null
try {
    foreach ($it in $items) {
        $tar = $null
        if ($Source) {
            foreach ($name in @("$($it.Kind).tar", $it.Tar)) {
                $p = Join-Path $Source $name
                if (Test-Path $p) { $tar = $p; break }
            }
            if (-not $tar) { throw "no $($it.Kind).tar or $($it.Tar) in $Source" }
            Write-Output "using $tar"
        } else {
            $tar = Join-Path $tmp $it.Tar
            Write-Output "downloading $($it.Tar)"
            Invoke-WebRequest -Uri ($base + $it.Tar) -OutFile $tar -UseBasicParsing
        }
        $out = Join-Path $tmp $it.Kind
        New-Item -ItemType Directory -Force $out | Out-Null
        & "$env:SystemRoot\System32\tar.exe" -xf $tar -C $out
        if ($LASTEXITCODE -ne 0) { throw "tar failed on $tar" }
        $onnx = Get-ChildItem $out -Recurse -Filter 'inference.onnx' | Select-Object -First 1
        if (-not $onnx) { throw "inference.onnx not found in $tar" }
        if (-not (Test-Sha $onnx.FullName $it.Sha)) { throw "SHA-256 mismatch for $($it.Kind) model in $tar" }
        Copy-Item $onnx.FullName (Join-Path $dst $it.Out) -Force
        Write-Output "ok $($it.Out)"
        if ($it.Kind -eq 'rec') {
            $yml = Join-Path $onnx.DirectoryName 'inference.yml'
            node (Join-Path $root 'crates\ocr\scripts\dict.mjs') $yml (Join-Path $dst 'dict.txt') | Out-Null
            if ($LASTEXITCODE -ne 0) { throw 'dict.mjs failed' }
            if (-not (Test-Sha (Join-Path $dst 'dict.txt') $dictSha)) { throw 'SHA-256 mismatch for dict.txt' }
            Write-Output 'ok dict.txt'
        }
    }
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
Write-Output "OCR models ready: $dst"
}

# --- Bergamot en -> zh-Hans: Firefox Translations model 2.2 ---
$mtDst = Join-Path $root 'models\bergamot\enzh'
$mtBase = 'https://firefox-settings-attachments.cdn.mozilla.net/main-workspace/translations-models/'
$mtItems = @(
    @{ Name = 'model.enzh.intgemm.alphas.bin'; File = 'a7ff7d5e-e67e-406c-a34b-a7edea35b10e.bin'; Sha = '4e5accc141373565ddc8fa1565bceaa8d0c3482a82cab8131c719ebcc6c2157c' },
    @{ Name = 'srcvocab.enzh.spm'; File = 'ea98c52c-58dc-45d5-af23-38f2b029d020.spm'; Sha = 'bd9b65504acc6d9726dd281f7defc2adb7c2c22d0688fe2f84697de25197c8c5' },
    @{ Name = 'trgvocab.enzh.spm'; File = 'bddbda68-d4d2-4317-a0a1-119caa47525e.spm'; Sha = 'aded6993c36e440284d11cec3f6b8aef9c0e43188a772d80be342a713adf223d' },
    @{ Name = 'lex.50.50.enzh.s2t.bin'; File = 'da8fccc0-31df-4665-9703-96d36606e019.bin'; Sha = '4a5e5827788060f1d718a8132b69440929387514a045796e9b77f935db68c055' }
)
New-Item -ItemType Directory -Force $mtDst | Out-Null
foreach ($it in $mtItems) {
    $out = Join-Path $mtDst $it.Name
    if (Test-Sha $out $it.Sha) { continue }
    Write-Output "downloading $($it.Name)"
    $part = "$out.part"
    Invoke-WebRequest -Uri ($mtBase + $it.File) -OutFile $part -UseBasicParsing
    if (-not (Test-Sha $part $it.Sha)) { Remove-Item $part; throw "SHA-256 mismatch for $($it.Name)" }
    Move-Item $part $out -Force
    Write-Output "ok $($it.Name)"
}
# Same settings Firefox uses (translations-engine.worker.js). Relative paths are resolved against this file.
$config = @'
models:
  - model.enzh.intgemm.alphas.bin
vocabs:
  - srcvocab.enzh.spm
  - trgvocab.enzh.spm
shortlist:
  - lex.50.50.enzh.s2t.bin
  - false
beam-size: 1
normalize: 1.0
word-penalty: 0
max-length-break: 128
mini-batch-words: 1024
workspace: 128
max-length-factor: 2.0
skip-cost: true
cpu-threads: 0
quiet: true
quiet-translation: true
gemm-precision: int8shiftAlphaAll
alignment: soft
'@
[IO.File]::WriteAllText((Join-Path $mtDst 'config.yml'), ($config -replace "`r`n", "`n"))
Write-Output "translation model ready: $mtDst"
