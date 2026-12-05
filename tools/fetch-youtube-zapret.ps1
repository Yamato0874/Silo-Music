param(
    [Parameter(Mandatory = $true)]
    [string] $SiloDirectory
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Add-Type -AssemblyName System.IO.Compression.FileSystem

$version = '2.0.0'
$archiveRoot = "zapret-discord-youtube-$version"
$archive = [System.IO.Path]::GetTempFileName()
try {
    $silo = (Resolve-Path -LiteralPath $SiloDirectory).Path
    $url = "https://github.com/Flowseal/zapret-discord-youtube/releases/download/$version/$archiveRoot.zip"
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $archive
    $hash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
    if ($hash -ne 'D684DD566FF286A4C4FC5615E06455058859F01E98142E2853468A9509AC3D70') {
        throw 'Unexpected YouTube runtime checksum.'
    }

    $destination = Join-Path $silo 'youtube-zapret'
    $zip = [System.IO.Compression.ZipFile]::OpenRead($archive)
    try {
        foreach ($file in @(
            'bin/winws2.exe',
            'bin/WinDivert.dll',
            'bin/WinDivert64.sys',
            'bin/cygwin1.dll',
            'bin/tls_clienthello_www_google_com.bin',
            'bin/quic_initial_www_google_com.bin',
            'lua/zapret-lib.lua',
            'lua/zapret-antidpi.lua'
        )) {
            $entry = $zip.GetEntry("$archiveRoot/$file")
            if ($null -eq $entry) { throw "Missing runtime file: $file" }
            $output = Join-Path $destination $file
            New-Item -ItemType Directory -Force (Split-Path -Parent $output) | Out-Null
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $output, $true)
        }
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../native/assets/youtube-zapret/LICENSE.txt') -Destination $destination
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../native/assets/youtube-zapret/youtube.txt') -Destination $destination
    } finally {
        $zip.Dispose()
    }
} finally {
    Remove-Item -LiteralPath $archive
}
