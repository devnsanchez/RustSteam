#requires -Version 7.0
# Ces sélections n'activent aucun test qui démarre Steam ou un jeu.
[CmdletBinding()]
param([string]$Sources = (Split-Path -Parent $PSScriptRoot), [switch]$HorsLigne)
$ErrorActionPreference = 'Stop'
function Invoke-TestsRustSteam {
    param([string]$Paquet, [string[]]$Parametres, [string[]]$Filtres)
    $flags = @('test', '--locked', '--release', '-p', $Paquet)
    if ($HorsLigne) { $flags += '--offline' }
    $flags += $Parametres
    if ($Filtres.Count) { $flags += @('--') + $Filtres }
    & cargo @flags
    if ($LASTEXITCODE -ne 0) { throw "Échec de la sélection $Paquet" }
}
Push-Location -LiteralPath $Sources
try {
    if (!(Test-Path -LiteralPath 'Cargo.lock')) { throw 'Sources RustSteam introuvables.' }
    Invoke-TestsRustSteam -Paquet depot -Parametres @('--lib') -Filtres @('install::pause_tests::')
    Invoke-TestsRustSteam -Paquet client -Parametres @('--features', 'image/gif', '--lib') -Filtres @(
        'game_friends::tests::', 'store::tests::', 'launch::tests::official_preference_', 'launch::official_windows', 'launch::tests::regular_and_anti_cheat', 'launch::tests::rocket_league',
        'launch::tests::anti_cheat', 'launch::tests::detects_anti_cheat', 'launch::tests::auto_login',
        'launch::tests::offline_mode_edits', 'launch::tests::host_count', 'transfers::tests::', 'installscript::elevated::tests::',
        'download::cancel_tests::', 'download::preparation_tests::', 'account_switch_', '--test-threads=1'
    )
    Invoke-TestsRustSteam -Paquet ruststeam -Parametres @('--bin', 'ruststeam') -Filtres @(
        'accounts::', 'profile_activity::', 'profile_titles::', 'account_switch_', 'login::',
        'links::tests::', 'pause_and_resume_clicks', 'download_regressions::', 'queue_buttons_move_only_the_selected_game',
        'recent::', 'tray::', 'startup::tests::', 'taskbar::', 'official_',
        'updater::tests::', 'app::pilot::tests::', 'app::tests::desktop_style_',
        'game_friends::tests::', 'themed_library_tests::', '--test-threads=1'
    )
    Invoke-TestsRustSteam -Paquet ui -Parametres @('--lib') -Filtres @(
        'brand::tests::', 'theme::tests::', 'widgets::markup_tests::'
    )
    Invoke-TestsRustSteam -Paquet themes -Parametres @('--lib') -Filtres @(
        'bundled::tests::', 'steam_replica_package_installs_and_resolves_every_era'
    )
    Invoke-TestsRustSteam -Paquet themes -Parametres @('--test', 'steam_replica_fidelity') -Filtres @()
    Invoke-TestsRustSteam -Paquet i18n -Parametres @('--lib') -Filtres @()
} finally {
    Pop-Location
}
