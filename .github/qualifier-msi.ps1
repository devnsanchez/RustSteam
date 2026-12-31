#requires -Version 7.4
# Appeler une fois par job GitHub hébergé windows-2025, sans jeton dans le step.
# Le retour à la version précédente est réservé à la machine jetable.
# Les MSI sont téléchargés et épinglés. Aucun lancement du client ou de Steam.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('aurora')][string]$App,
    [Parameter(Mandatory)][ValidateSet('fresh','upgrade')][string]$Mode,
    [Parameter(Mandatory)][string]$Package,
    [Parameter(Mandatory)][string]$Sha256,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$ExeSha256,
    [string]$PreviousPackage,
    [string]$PreviousSha256,
    [string]$PreviousVersion
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or ![Environment]::Is64BitProcess -or
    $env:CI -cne 'true' -or $env:GITHUB_ACTIONS -cne 'true' -or
    $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or $env:RUNNER_OS -cne 'Windows' -or
    $env:RUNNER_ARCH -cne 'X64' -or (Get-CimInstance Win32_OperatingSystem).ProductType -ne 3 -or
    [Environment]::OSVersion.Version.Build -ne 26100 -or
    $env:GITHUB_REPOSITORY -cnotmatch '^devnsanchez/RustSteam$' -or
    $env:GITHUB_REF -cne 'refs/heads/main' -or $env:GITHUB_EVENT_NAME -cne 'workflow_dispatch' -or
    $env:GITHUB_SHA -cnotmatch '^[0-9a-f]{40}$' -or $env:GITHUB_RUN_ID -notmatch '^[0-9]+$' -or
    $env:GITHUB_WORKFLOW_REF -cne 'devnsanchez/RustSteam/.github/workflows/qualifier-msi.yml@refs/heads/main' -or
    $env:GITHUB_WORKFLOW_SHA -cne $env:GITHUB_SHA -or
    !$env:RUNNER_TEMP -or !$env:GITHUB_WORKSPACE -or $env:GH_TOKEN -or $env:GITHUB_TOKEN) {
    throw 'Ce banc exige un job GitHub hébergé windows-2025 sur la branche principale, sans jeton.'
}

# Ne jamais laisser un chemin ou un condensat de workflow choisir à lui seul un EXE.
$case = @{
    Name='RustSteam'; Binary='ruststeam.exe'
    Key='RustPilot\Installations\aurora'; Upgrade='{53A789D8-506E-56F5-9BF6-8F2FB6AEC513}'
    Old='1.0.10'; Baseline='246151a292ba25ed1b5205b2fd337fc76189dea99cfd9b9bae2a69d7b73a0d59'
    Setup='6062b72886c0440073279457d376249c42254499f22710c3a2f65f1e1235b57e'
    Exe='83357f3947c75d0df749990b3a8aa157fcb2ee9863db60d2df54843ab2d54647'
}
$upgrade = $Mode -eq 'upgrade'
if ($Version -cne '1.0.11' -or $Sha256 -ne $case.Setup -or $ExeSha256 -ne $case.Exe) {
    throw 'Version ou empreinte hors du périmètre validé.'
}
if ($upgrade) {
    if (!$PreviousPackage -or $PreviousVersion -cne $case.Old -or $PreviousSha256 -ne $case.Baseline) {
        throw 'Référence publique antérieure incorrecte.'
    }
} elseif ($PreviousPackage -or $PreviousVersion -or $PreviousSha256) {
    throw 'Aucune référence antérieure en installation neuve.'
}

function Assert-PlainPath([string]$Path) {
    $entry = Get-Item -LiteralPath $Path -Force
    while ($entry) {
        if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Lien de fichiers interdit.' }
        $entry = if ($entry -is [IO.DirectoryInfo]) { $entry.Parent } else { $entry.Directory }
    }
}

function Open-PinnedPackage([string]$Path, [string]$Digest) {
    $extension = '.msi'
    if ($Path -notmatch '^[a-z]:\\[^:]+$' -or [IO.Path]::GetExtension($Path) -ne $extension) {
        throw 'Fichier local absolu requis.'
    }
    $resolved = (Get-Item -LiteralPath $Path -Force).FullName
    $roots = @($env:RUNNER_TEMP, $env:GITHUB_WORKSPACE)
    if (!($roots | Where-Object { $resolved.StartsWith([IO.Path]::GetFullPath($_).TrimEnd('\') + '\', 'OrdinalIgnoreCase') })) {
        throw 'Paquet hors des répertoires du job.'
    }
    Assert-PlainPath $resolved
    $stream = [IO.File]::Open($resolved, 'Open', 'Read', 'Read')
    try {
        if ((Get-FileHash -InputStream $stream -Algorithm SHA256).Hash -ne $Digest) { throw 'Empreinte du paquet incorrecte.' }
        return $stream
    } catch { $stream.Dispose(); throw }
}

function Get-MsiIdentity([string]$Path, [string]$ExpectedVersion) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $db = $null
    try {
        $db = $installer.OpenDatabase($Path, 0)
        if ($db.SummaryInformation(0).Property(7) -cnotmatch '^x64;') { throw 'Architecture MSI incorrecte.' }
        $view = $db.OpenView('SELECT `Property`,`Value` FROM `Property`')
        $properties = @{}
        try {
            [void]$view.Execute()
            while ($row = $view.Fetch()) { $properties[$row.StringData(1)] = $row.StringData(2) }
        } finally { [void]$view.Close() }
        if ($properties.ProductName -cne $case.Name -or $properties.UpgradeCode -ne $case.Upgrade -or
            $properties.ProductVersion -cne $ExpectedVersion -or $properties.MSIRESTARTMANAGERCONTROL -ne 'Disable' -or
            $properties.ProductCode -notmatch '^\{[a-f0-9-]{36}\}$' -or $properties['ALLUSERS']) {
            throw 'Identité ou portée MSI incorrecte.'
        }
        $view = $db.OpenView('SELECT `Name` FROM `_Tables`')
        try {
            [void]$view.Execute()
            while ($row = $view.Fetch()) {
                if ($row.StringData(1) -in 'ServiceControl','ServiceInstall','SelfReg','BindImage','Binary','CustomAction') {
                    throw 'Composant actif inattendu dans le MSI.'
                }
            }
        } finally { [void]$view.Close() }
        $view = $db.OpenView('SELECT `Name`,`Data` FROM `Icon`')
        try {
            [void]$view.Execute()
            $row = $view.Fetch()
            if (!$row -or $row.StringData(1) -cne $properties.ARPPRODUCTICON) { throw 'Icône MSI introuvable.' }
            $size = $row.DataSize(2)
            if ($size -le 0 -or $size -gt 2097152) { throw 'Taille de ressource invalide.' }
            $bytes = [Text.Encoding]::Latin1.GetBytes($row.ReadStream(2, $size, 1))
            if ($bytes.Length -ne $size -or $view.Fetch()) { throw 'Flux de ressource invalide.' }
            $icon = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
        } finally { [void]$view.Close() }
        return @{ Code=$properties.ProductCode; Icon=$icon }
    } finally {
        if ($db) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($db) }
        [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($installer)
    }
}

$local = [Environment]::GetFolderPath('LocalApplicationData')
if (!$local -or $local -ne $env:LOCALAPPDATA) { throw 'Environnement de test incorrect.' }
$directory = Join-Path $local "Programs\$($case.Name)"
$binary = Join-Path $directory $case.Binary
$profiles = @(
    (Join-Path $env:APPDATA 'AuroraMulti\data\app.ron')
    (Join-Path $env:APPDATA 'SteamInRust\SteamInRust\config\profil-fictif.json')
)
$windowsInstaller = New-Object -ComObject WindowsInstaller.Installer
$registry = "HKCU:\Software\$($case.Key)"
$linkName = "$($case.Name).lnk"
$links = @(Join-Path ([Environment]::GetFolderPath('Programs')) $linkName)
$empty = @($directory, $registry) + $profiles
foreach ($path in ($empty + $links)) {
    if (Test-Path -LiteralPath $path) { throw 'État initial non vierge.' }
}

function Assert-Shortcut([string]$Path, [string]$MsiIconHash) {
    if (!(Test-Path -LiteralPath $Path -PathType Leaf)) { throw 'Raccourci absent.' }
    Assert-PlainPath $Path
    # Lecture seule du lien existant. Ne pas appeler Save ni ouvrir sa cible.
    $shell = New-Object -ComObject WScript.Shell
    $link = $null
    try {
        $link = $shell.CreateShortcut($Path)
        if ($link.TargetPath -ne $binary -or $link.Arguments) { throw 'Cible du raccourci incorrecte.' }
        $icon = [Environment]::ExpandEnvironmentVariables([string]$link.IconLocation)
        if ($icon -match ',\s*(-?\d+)$' -and [int]$Matches[1] -ne 0) { throw 'Index incorrect.' }
        $icon = ($icon -replace ',\s*0$','').Trim('"')
        if ($MsiIconHash) {
            if (!$icon -or (Get-FileHash -LiteralPath $icon).Hash -ne $MsiIconHash) {
                throw 'Icône du raccourci différente de celle du MSI.'
            }
        }
    } finally {
        if ($link) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($link) }
        [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($shell)
    }
}

function Assert-Closed {
    if ((Get-Process -Name ruststeam,ruststeam-html-helper,steamhost,steam -ErrorAction SilentlyContinue) -or
        (Get-Event -SourceIdentifier $watch -ErrorAction SilentlyContinue)) {
        throw 'Démarrage du client détecté.'
    }
}

function Install-CheckedPackage([IO.FileStream]$Stream, [string]$ExpectedVersion, [string]$ExpectedDigest) {
    Assert-Closed
    $file = $Stream.Name
    $identity = Get-MsiIdentity $file $ExpectedVersion
    $iconDigest = $identity.Icon
    $productCode = $identity.Code
    if ($windowsInstaller.ProductState($productCode) -ne -1) { throw 'Code de produit déjà installé.' }
    $tool = Join-Path $env:SystemRoot 'System32\msiexec.exe'
    $arguments = @('/i', ('"' + $file + '"'), '/qn', '/norestart', 'REBOOT=ReallySuppress', 'MSIRESTARTMANAGERCONTROL=Disable')
    $setup = Start-Process -FilePath $tool -ArgumentList $arguments -WindowStyle Hidden -Wait -PassThru
    if ($setup.ExitCode -ne 0) { throw "Échec de l’installation, code $($setup.ExitCode)." }
    Assert-Closed
    # La clé Uninstall de HKCU ne recense pas tous les produits MSI par utilisateur.
    $family = @($windowsInstaller.RelatedProducts($case.Upgrade))
    if ($family.Count -ne 1 -or $family[0] -ne $productCode -or
        $windowsInstaller.ProductState($productCode) -ne 5 -or
        $windowsInstaller.ProductInfo($productCode, 'ProductName') -cne $case.Name -or
        $windowsInstaller.ProductInfo($productCode, 'VersionString') -cne $ExpectedVersion) {
        throw 'Version ou nom incorrect dans les programmes installés.'
    }
    if ((Get-ItemPropertyValue -LiteralPath $registry -Name Version) -cne $ExpectedVersion -or
        (Get-ItemPropertyValue -LiteralPath $registry -Name StartMenu) -ne 1) { throw 'Registre MSI incohérent.' }
    Assert-PlainPath $binary
    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($binary)
    $hash = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash
    if ($info.ProductName -cne $case.Name -or $info.ProductVersion -cne $ExpectedVersion -or
        ($ExpectedDigest -and $ExpectedDigest -ne $hash)) { throw 'Version ou empreinte installée incorrecte.' }
    $files = @{
        'LICENSE' = '7e33f535fe7b33bdf8a29a76f62e35e19ee4174783082c0562cc5eb37ea1a95e'
        'SDL3-LICENSE.txt' = '1c040b8271b37e5076359f8fd54240e371114112924d2df81ef87c7d6a1dfdfd'
        'SDL3.dll' = '2b4b128d8d510cc2d442693cf848c050d700d43dc667afe9e5fd82b0570d667e'
        'steamclient.dll' = '707ae4fd2a3c41d386a30ce2202c5681dbd88ba49d9585a77d954a4bef33572f'
        'steamclient32.dll' = 'e9402afb95fb4940ac592fb12fd428a41286e4805e7686177ca98095fb44fbc4'
        'steamhost.exe' = '4d6289d37291f62687503898790ed41b7d670f6f04cbb2b6119db0ea6327a7f1'
        'ruststeam-html-helper.exe' = $ExpectedVersion -eq '1.0.10' ?
            '8f07179dbbd9843a8e4cbf5c303c063aabbf2cdfb57c061f55697ab3b64b882f' :
            '538c4a3db87955cdc12d717099e2630120d7e65b29b39b604c3bd67766354c5f'
    }
    if (@(Get-ChildItem -LiteralPath $directory -Force).Count -ne 8) { throw 'Contenu inattendu.' }
    foreach ($name in $files.Keys) {
        $path = Join-Path $directory $name
        Assert-PlainPath $path
        if ((Get-FileHash -LiteralPath $path).Hash -ne $files[$name]) { throw "Empreinte invalide pour $name." }
    }
    foreach ($path in $links) { Assert-Shortcut $path $iconDigest }
    Write-Host "$App $ExpectedVersion EXE SHA256 $hash / $($links.Count) raccourci(s) conforme(s)"
    return $productCode
}

$watch = 'qualification-' + [guid]::NewGuid().ToString('N')
$next = Open-PinnedPackage $Package $case.Setup
$old = $null
$subscribed = $false
try {
    if ($upgrade) { $old = Open-PinnedPackage $PreviousPackage $case.Baseline }
    # Observation passive des démarrages, y compris d'un processus déjà terminé.
    $null = Register-CimIndicationEvent -SourceIdentifier $watch -Query "SELECT * FROM Win32_ProcessStartTrace WHERE ProcessName='ruststeam.exe' OR ProcessName='ruststeam-html-helper.exe' OR ProcessName='steamhost.exe' OR ProcessName='steam.exe'"
    $subscribed = $true
    if ($upgrade) {
        $previousHash = '59dab1b5785c47c5acc82f7a32f90f06a1a1c2b3f27a6389b29309bfdb8e191d'
        $previousKey = Install-CheckedPackage $old $PreviousVersion $previousHash
        $markers = @{}
        foreach ($marker in $profiles) {
            $folder = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($marker))
            Assert-PlainPath $folder.FullName
            if (Test-Path -LiteralPath $marker) { throw 'Profil déjà présent.' }
            $sample = @{ qualification = [guid]::NewGuid().ToString('N') } | ConvertTo-Json -Compress
            [IO.File]::WriteAllText($marker, $sample)
            $markers[$marker] = (Get-FileHash -LiteralPath $marker).Hash
        }
    }
    $currentKey = Install-CheckedPackage $next $Version $case.Exe
    if ($upgrade) {
        if ($previousKey -eq $currentKey -or $windowsInstaller.ProductState($previousKey) -ne -1) {
            throw 'Ancienne version MSI encore enregistrée.'
        }
        foreach ($marker in $markers.Keys) {
            Assert-PlainPath $marker
            if ((Get-FileHash -LiteralPath $marker).Hash -ne $markers[$marker]) { throw 'Profil fictif altéré.' }
        }
        Write-Host "Mise à niveau depuis $PreviousVersion, témoins des deux profils conservés."
    }
    Assert-Closed
    $tool = Join-Path $env:SystemRoot 'System32\msiexec.exe'
    $remove = Start-Process -FilePath $tool -ArgumentList '/x',$currentKey,'/qn','/norestart','REBOOT=ReallySuppress' -WindowStyle Hidden -Wait -PassThru
    if ($remove.ExitCode -ne 0 -or @($windowsInstaller.RelatedProducts($case.Upgrade)).Count -or
        (Test-Path -LiteralPath $binary) -or (Test-Path -LiteralPath $links[0])) {
        throw 'Désinstallation incomplète.'
    }
    if ($upgrade) {
        foreach ($marker in $markers.Keys) {
            if ((Get-FileHash -LiteralPath $marker).Hash -ne $markers[$marker]) { throw 'Profil altéré au retrait.' }
        }
        $restored = Install-CheckedPackage $old $PreviousVersion $previousHash
        if ($restored -ne $previousKey) { throw 'Version antérieure non restaurée.' }
        foreach ($marker in $markers.Keys) {
            if ((Get-FileHash -LiteralPath $marker).Hash -ne $markers[$marker]) { throw 'Profil altéré à la restauration.' }
        }
        Write-Host 'Version précédente restaurée avec les deux profils fictifs.'
    }
    Start-Sleep -Seconds 2
    Assert-Closed
    Write-Host "$App $Mode $Version $Sha256 OK (Windows Server $([Environment]::OSVersion.Version))"
} finally {
    if ($subscribed) { Unregister-Event -SourceIdentifier $watch }
    if ($old) { $old.Dispose() }
    $next.Dispose()
}
