# Prepare local GitHub Release assets only. No upload, tag or commit.
[CmdletBinding()]
param(
    [string] $Tag,
    [switch] $Offline
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    $metadata = cargo metadata --no-deps --format-version 1 --locked | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Cannot read locked Cargo metadata.' }
    $version = ($metadata.packages | Where-Object name -EQ 'pigeon-desktop').version
    if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'A stable X.Y.Z Cargo version is required.' }
    if (!$Tag) { $Tag = "v$version" }
    if ($Tag -cne "v$version") { throw "Expected tag v$version, got $Tag." }
    $buildArgs = @('build','--locked','--release','-p','pigeon-desktop','--bin','pigeon-desktop','--message-format=json-render-diagnostics')
    if ($Offline) { $buildArgs += '--offline' }
    $artifacts = @(cargo @buildArgs | ForEach-Object {
        $item = $_ | ConvertFrom-Json
        if ($item.reason -eq 'compiler-artifact' -and $item.target.name -eq 'pigeon-desktop' -and $item.executable) {
            $item.executable
        }
    })
    if ($LASTEXITCODE -ne 0 -or $artifacts.Count -ne 1) { throw 'Desktop Release build failed.' }

    # Verify the PE machine type before assigning a Windows x64 filename.
    $stream = [IO.BinaryReader]::new([IO.File]::OpenRead($artifacts[0]))
    try {
        if ($stream.BaseStream.Length -gt 128MB -or $stream.ReadUInt16() -ne 0x5a4d) { throw 'Invalid desktop image.' }
        $stream.BaseStream.Position = 0x3c
        $stream.BaseStream.Position = $stream.ReadUInt32()
        if ($stream.ReadUInt32() -ne 0x4550 -or $stream.ReadUInt16() -ne 0x8664) { throw 'Expected a Windows x64 build.' }
    } finally {
        $stream.Dispose()
    }

    $reported = (& $artifacts[0] --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $reported -cnotmatch '^PigeonChat ([0-9.]+) \(protocol (\d+)\)$' -or $Matches[1] -cne $version) {
        throw "Unexpected desktop build version: $reported"
    }
    $assetName = "pigeon-desktop-windows-x64-p$($Matches[2]).exe"
    $directory = Join-Path $metadata.target_directory "release/github/$Tag"
    [void][IO.Directory]::CreateDirectory($directory)
    $asset = Join-Path $directory $assetName
    Copy-Item -LiteralPath $artifacts[0] -Destination $asset -Force
    $sha256 = (Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath "$asset.sha256" -Value "$sha256  $assetName" -Encoding ascii
    [PSCustomObject]@{ Tag = $Tag; Desktop = $asset; SHA256 = $sha256 }
} finally {
    Pop-Location
}
