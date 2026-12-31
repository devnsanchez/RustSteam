#requires -Version 7.0
# GitHub Actions, windows-latest. Update an existing Windows RustSteam installation.
$ErrorActionPreference = 'Stop'
$previousFlags = $env:CARGO_ENCODED_RUSTFLAGS
Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    if (Test-Path -LiteralPath 'update-out') { throw 'Expected a clean checkout without update-out.' }
    $env:CARGO_PROFILE_RELEASE_LTO = 'off'
    $env:CARGO_PROFILE_RELEASE_OPT_LEVEL = '2'
    $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '16'
    # Remap source paths in compiler diagnostics in all crates, including
    # dependencies. The unit separator preserves spaces in Windows profiles.
    $rustFlags = @()
    if ($previousFlags) { $rustFlags += $previousFlags }
    elseif ($env:RUSTFLAGS) { $rustFlags += $env:RUSTFLAGS.Trim() -split '\s+' }
    if ($env:USERPROFILE) { $rustFlags += "--remap-path-prefix=$env:USERPROFILE=/build/user" }
    if ($env:CARGO_HOME) { $rustFlags += "--remap-path-prefix=$env:CARGO_HOME=/build/cargo" }
    $rustFlags += "--remap-path-prefix=$($PWD.Path)=/build/ruststeam"
    $env:CARGO_ENCODED_RUSTFLAGS = $rustFlags -join [char]31
    $flags = @('--locked', '--release', '--target-dir', 'target', '-p', 'ruststeam', '--bin', 'ruststeam', '-j', '3')
    & cargo +stable-x86_64-pc-windows-msvc test --locked --release --target-dir target -p client --lib --features image/gif -j 3 -- game_friends::tests:: store::tests:: launch::official_windows:: launch::tests::rocket_league launch::tests::official_preference_ launch::tests::anti_cheat_integrated_ transfers::tests::game_pause_ installscript::elevated::tests:: --test-threads=1
    if ($LASTEXITCODE -ne 0) { throw 'RustSteam client tests failed.' }
    & cargo +stable-x86_64-pc-windows-msvc test @flags -- game_friends::tests:: official_steam_preference_is_per_profile_ updater::tests:: app::pilot::tests:: startup::tests:: tray:: links::tests::ruststeam_logo_svg_loads app::tests::desktop_style_ login::tests::account_action themed_library_tests::steam_ download_regressions:: queue_buttons_move_only_the_selected_game --test-threads=1
    if ($LASTEXITCODE -ne 0) { throw 'RustSteam update tests failed.' }
    & cargo +stable-x86_64-pc-windows-msvc build @flags
    if ($LASTEXITCODE -ne 0) { throw 'RustSteam build failed.' }
    $binary = Get-Item -LiteralPath 'target\release\ruststeam.exe'
    if ($binary.Length -le 0) { throw 'Empty RustSteam executable.' }
    & cargo +stable-x86_64-pc-windows-msvc build --locked --release --target-dir target -p html_helper --bin ruststeam-html-helper -j 3
    if ($LASTEXITCODE -ne 0) { throw 'RustSteam HTML helper build failed.' }
    & "$PSScriptRoot\Assert-RustSteamBinaries.ps1" -Directory 'target\release'
    New-Item -ItemType Directory -Path 'update-out' | Out-Null
    Copy-Item -LiteralPath $binary.FullName -Destination 'update-out\ruststeam.exe'
    Copy-Item -LiteralPath 'target\release\ruststeam-html-helper.exe' -Destination 'update-out\ruststeam-html-helper.exe'
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previousFlags
    Pop-Location
}
