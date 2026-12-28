#requires -Version 7.0
<#
Prépare la personnalisation dans un dépôt neuf et indépendant.
La révision cible doit déjà être présente dans le dépôt local principal.
N'installe rien, ne lance ni Steam ni Aurora et ne contacte aucun serveur.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Revision,
    [Parameter(Mandatory)][string]$Destination
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$base = 'aff44337c2c3564eda045cc3d9543d1128e14b4e'
$mod = 'cb413e856fe91d80d71a54098846962b0c411cd7'
$tree = '6b8dac2e77bc1644657665533710573f631a82ce'
$dest = [IO.Path]::GetFullPath($Destination, (Get-Location).Path)
if (Test-Path -LiteralPath $dest) { throw "Destination existante, choisir un dossier neuf. $dest" }
if ($dest.StartsWith($root + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Choisir une destination hors du dépôt principal.'
}
if ($env:GIT_DIR -or $env:GIT_INDEX_FILE -or $env:GIT_WORK_TREE -or $env:GIT_OBJECT_DIRECTORY) {
    throw 'Ouvrir une session sans redirection des chemins Git.'
}
function Invoke-PortageGit {
    & git @args
    if ($LASTEXITCODE -ne 0) { throw "Erreur Git $($args[0])" }
}
$project = Invoke-PortageGit -C $root rev-parse --show-toplevel
if ([IO.Path]::GetFullPath($project) -ne $root) { throw 'Exécuter depuis le dépôt Aurora restauré.' }
$next = Invoke-PortageGit -C $root rev-parse --verify --end-of-options "$Revision^{commit}"
if ((Invoke-PortageGit -C $root rev-parse --verify "$mod^") -ne $base) { throw 'La base du correctif diffère.' }
if ((Invoke-PortageGit -C $root rev-parse --verify "$mod^{tree}") -ne $tree) { throw 'Instantané modifié.' }
New-Item -ItemType Directory -Path $dest | Out-Null
Invoke-PortageGit -C $dest init -q -b portage
Invoke-PortageGit -C $dest config core.autocrlf false
Invoke-PortageGit -C $dest fetch -q --update-shallow --no-tags --no-recurse-submodules $root ($next + ':refs/heads/amont') ($mod + ':refs/tags/aurora-multi-2026-12-26-rc8')
Invoke-PortageGit -C $dest switch -q -c adaptation amont
& git -C $dest -c merge.conflictStyle=diff3 cherry-pick --no-commit $mod
if ($LASTEXITCODE -ne 0) {
    & git -C $dest diff --name-only --diff-filter=U
    throw "Portage interrompu. Examiner les conflits dans $dest. Le dépôt principal et le programme installé restent intacts."
}
Invoke-PortageGit -C $dest diff --cached --check
$actual = Invoke-PortageGit -C $dest write-tree
if ($next -eq $base -and $actual -ne $tree) { throw 'Le résultat diffère de la version de référence.' }
Invoke-PortageGit -C $dest diff --cached --shortstat
Write-Output "Version préparée dans $dest"
Write-Output "Arbre obtenu $actual"
Write-Output 'Relire les changements, compiler et tester avant toute installation.'
