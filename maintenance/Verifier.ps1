#requires -Version 7.0
[CmdletBinding()]
param([switch]$Installation)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$manifest = Get-Content -Raw -LiteralPath (Join-Path $root 'Empreintes.json') | ConvertFrom-Json
$checked = 0
$installed = 0
foreach ($item in $manifest.fichiers) {
    $file = [IO.Path]::GetFullPath($item.chemin, $root)
    if (!$file.StartsWith($root + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) { throw 'Chemin incorrect.' }
    if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $item.sha256) { throw "Fichier altéré $($item.chemin)" }
    $checked++
    if ($Installation -and $item.chemin -like 'Application/*') {
        $path = Join-Path 'C:\Program Files\Aurora Multi-comptes' ([IO.Path]::GetFileName($file))
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $item.sha256) { throw "Installation différente $path" }
        $installed++
    }
}
if ($checked -ne $manifest.nombre -or $checked -lt 9) { throw 'Manifeste incomplet.' }
if ($Installation -and $installed -ne 9) { throw 'Nombre de fichiers installés inattendu.' }
Write-Output "Sauvegarde vérifiée pour $checked fichiers."
if ($Installation) { Write-Output "Installation identique pour $installed fichiers." }
