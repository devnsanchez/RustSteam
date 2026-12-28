#requires -Version 7.0
# Les fichiers à distribuer sont énumérés dans le manifeste WiX.
[CmdletBinding()]
param(
    [string]$Dist = (Join-Path $PSScriptRoot '..\update-out'),
    [string]$Output = (Join-Path $PSScriptRoot '..'),
    [string]$Wix,
    [string]$Archive
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$Dist = (Resolve-Path -LiteralPath $Dist).Path
$version = (Select-String -Path "$root\Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if ($version -notmatch '^\d{1,3}\.\d{1,3}\.\d{1,5}$') { throw 'Version MSI invalide.' }
$target = Join-Path $root 'target'
$null = [IO.Directory]::CreateDirectory($Output)
# Le préfixe du paquet reprend l’identifiant stable du connecteur RustPilot utilisé par RustApps.
$msi = Join-Path $Output "RustPilot-aurora-$version-windows-x64.msi"
& "$PSScriptRoot\Assert-RustSteamBinaries.ps1" -Directory $Dist
if (!$Wix) {
    # Utiliser la version validée de WiX sans modifier les outils globaux de la machine.
    $tools = Join-Path $target ("wix-ci-" + [guid]::NewGuid().ToString('N'))
    [void][IO.Directory]::CreateDirectory($tools)
    $zip = Join-Path $tools 'wix.nupkg'
    $url = 'https://api.nuget.org/v3-flatcontainer/wix/5.0.2/wix.5.0.2.nupkg'
    $sha256 = 'f30ef0c74e2a986126539c5780be93ac24e8136eaf723b1937b26272703ae173'
    Invoke-WebRequest -Uri $url -OutFile $zip -MaximumRetryCount 3
    if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $sha256) {
        throw 'Empreinte du paquet NuGet WiX incorrecte.'
    }
    [IO.Compression.ZipFile]::ExtractToDirectory($zip, $tools)
    $wix = Join-Path $tools 'tools\net6.0\any\wix.dll'
    if (!(Test-Path -LiteralPath $wix -PathType Leaf)) { throw 'WiX absent du paquet.' }
}
# Seules les dépendances épinglées sont reprises, jamais le programme amont.
if (!$Archive) {
    $Archive = Join-Path $target 'runtime-649aa8b5.zip'
    if (!(Test-Path -LiteralPath $Archive)) {
        Invoke-WebRequest -Uri 'https://github.com/mollie2999/Aurora/releases/download/v1.0.0-rc8/Aurora-1.0.0-rc8-portable.zip' -OutFile $Archive -MaximumRetryCount 3
    }
}
if ((Get-FileHash -LiteralPath $Archive).Hash -ne '649aa8b570b1e1823559da5ef63be677a0b3952d8261d1e23b1846cb83a280e4') { throw 'Archive de dépendances incorrecte.' }
$zipFile = [IO.Compression.ZipFile]::OpenRead($Archive)
try {
    # Le client indique le chemin du nouvel auxiliaire HTML aux deux DLL de la rc8.
    $dependencies = @('LICENSE','SDL3-LICENSE.txt','SDL3.dll','steamclient.dll','steamclient32.dll','steamhost.exe')
    foreach ($name in $dependencies) {
        $entry = $zipFile.GetEntry($name)
        if (!$entry -or !$entry.Length) { throw "Dépendance absente : $name" }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $Dist $name), $true)
    }
} finally { $zipFile.Dispose() }
& dotnet $Wix build "$PSScriptRoot\Windows.wxs" -arch x64 -d "Version=$version" -d "Root=$root" -d "Dist=$Dist" -pdbtype none -o $msi
if ($LASTEXITCODE -or !(Test-Path -LiteralPath $msi)) { throw 'Échec de création du MSI.' }
# Vérifier le contenu réellement archivé, sans lancer le programme ni installer le MSI.
$check = Join-Path $target ("msi-check-" + [guid]::NewGuid().ToString('N'))
$payload = Join-Path $check 'payload'
$listing = Join-Path $check 'package.wxs'
[void][IO.Directory]::CreateDirectory($check)
& dotnet $Wix msi decompile $msi -x $payload -o $listing
if ($LASTEXITCODE) { throw 'Extraction du MSI impossible.' }
[xml]$manifest = Get-Content -LiteralPath $listing -Raw
$package = $manifest.Wix.Package
if ($package.Name -cne 'RustSteam' -or $package.Version -ne $version) { throw 'Identité du MSI incorrecte.' }
$files = @($manifest.SelectNodes("//*[local-name()='File']"))
$expected = @('ruststeam.exe','ruststeam-html-helper.exe') + $dependencies
if ($files.Count -ne $expected.Count -or @(Get-ChildItem -LiteralPath $payload -File -Recurse -Force).Count -ne ($expected.Count + 1)) {
    throw 'Contenu inattendu du MSI.'
}
foreach ($name in $expected) {
    $matchesForName = @($files | Where-Object { $_.Name -ceq $name })
    if ($matchesForName.Count -ne 1) { throw "Fichier absent ou dupliqué dans le MSI : $name" }
    $extracted = Join-Path $payload "File\$($matchesForName[0].Id)"
    if ((Get-FileHash -LiteralPath $extracted).Hash -ne (Get-FileHash -LiteralPath "$Dist\$name").Hash) {
        throw "Contenu incorrect dans le MSI : $name"
    }
}
if ((Get-FileHash -LiteralPath "$payload\Icon\RustSteam.exe").Hash -ne (Get-FileHash -LiteralPath "$root\assets\icon.ico").Hash) {
    throw 'Icône du MSI incorrecte.'
}
Get-FileHash -LiteralPath $msi
