#requires -Version 7.0
param([Parameter(Mandatory)][string]$Directory)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath "$PSScriptRoot\..").Path
$icon = [IO.File]::ReadAllBytes((Join-Path $root 'assets\icon.ico'))
$sizes = 16,20,24,32,40,48,64,96,128,256
if ([BitConverter]::ToUInt32($icon,0) -ne 65536 -or [BitConverter]::ToUInt16($icon,4) -ne $sizes.Count) {
    throw 'Ressource ICO RustSteam inattendue.'
}
foreach ($exe in 'ruststeam.exe','ruststeam-html-helper.exe') {
    $file = Get-Item -LiteralPath (Join-Path $Directory $exe)
    if ($file.VersionInfo.ProductName -cne 'RustSteam' -or $file.VersionInfo.OriginalFilename -cne $exe) {
        throw "Identité Windows incorrecte pour $exe."
    }
    # Latin-1 preserves every byte, including the zero bytes of UTF-16.
    $text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($file.FullName))
    # Windows embeds each PNG frame separately in the executable.
    for ($i = 0; $i -lt $sizes.Count; $i++) {
        $entry = 6 + 16 * $i
        $length = [BitConverter]::ToUInt32($icon,$entry + 8)
        $offset = [BitConverter]::ToUInt32($icon,$entry + 12)
        if ($icon[$entry] -ne ($sizes[$i] % 256) -or $icon[$entry + 1] -ne $icon[$entry] -or
            !$length -or $offset -lt (6 + 16 * $sizes.Count) -or $offset + $length -gt $icon.Length -or
            !$text.Contains([Text.Encoding]::Latin1.GetString($icon,$offset,$length), [StringComparison]::Ordinal)) {
            throw "Icône RustSteam $($sizes[$i]) px absente ou différente dans $exe."
        }
    }
    foreach ($prefix in @('C:\Users\','C:/Users/', $env:USERPROFILE, $root)) {
        if (!$prefix) { continue }
        foreach ($enc in @([Text.Encoding]::UTF8, [Text.Encoding]::Unicode)) {
            $marker = [Text.Encoding]::Latin1.GetString($enc.GetBytes($prefix))
            if ($text.Contains($marker, [StringComparison]::OrdinalIgnoreCase)) {
                throw "Local compiler path in $exe. Distribution stopped."
            }
        }
    }
}
