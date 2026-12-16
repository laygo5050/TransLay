<#
Puts the PP-OCRv5 models into models\ppocrv5 (det.onnx, rec.onnx, dict.txt) and checks their SHA-256.
The models are not in git. Source: PaddleX official inference models (Apache-2.0), see crates\ocr\README.md.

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

if ((Test-Sha (Join-Path $dst 'det.onnx') $items[0].Sha) -and (Test-Sha (Join-Path $dst 'rec.onnx') $items[1].Sha) -and (Test-Sha (Join-Path $dst 'dict.txt') $dictSha)) {
    Write-Output "models already in place: $dst"
    exit 0
}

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
Write-Output "models ready: $dst"
