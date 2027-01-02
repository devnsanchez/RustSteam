"""Vérification complémentaire avant conservation temporaire du MSI sur Actions."""
from hashlib import sha256
from pathlib import Path
import re
import sys

# Octets du kit de référence contrôlé par Build-Installer.ps1 (archive 649aa8b5).
# Les chemins de compilation des deux DLL correspondent au compte du runner amont.
RUNTIME = {
    "LICENSE": "7e33f535fe7b33bdf8a29a76f62e35e19ee4174783082c0562cc5eb37ea1a95e",
    "SDL3-LICENSE.txt": "1c040b8271b37e5076359f8fd54240e371114112924d2df81ef87c7d6a1dfdfd",
    "SDL3.dll": "2b4b128d8d510cc2d442693cf848c050d700d43dc667afe9e5fd82b0570d667e",
    "steamclient.dll": "707ae4fd2a3c41d386a30ce2202c5681dbd88ba49d9585a77d954a4bef33572f",
    "steamclient32.dll": "e9402afb95fb4940ac592fb12fd428a41286e4805e7686177ca98095fb44fbc4",
    "steamhost.exe": "4d6289d37291f62687503898790ed41b7d670f6f04cbb2b6119db0ea6327a7f1",
}
PROGRAMS = {"ruststeam.exe", "ruststeam-html-helper.exe"}
PRIVATE = re.compile(
    rb"(?i)(?:[A-Z]:[\\/]+Users[\\/]|/home/[a-z0-9._-]+/|"
    rb"@(?:gmail|hotmail|outlook|yahoo|icloud)\.(?:fr|com)\b|"
    rb"github_pat_[A-Za-z0-9_]{20,}|gh[pours]_[A-Za-z0-9]{30,}|"
    rb"-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----)"
)


def check(folder, msi):
    if not re.fullmatch(r"RustPilot-aurora-\d+\.\d+\.\d+-windows-x64\.msi", msi.name):
        raise ValueError("Nom de paquet inattendu")
    if not msi.is_file() or msi.is_symlink() or msi.stat().st_size == 0:
        raise ValueError("MSI absent ou incorrect")
    entries = {item.name for item in folder.iterdir()}
    if entries != PROGRAMS.union(RUNTIME):
        raise ValueError("Liste de fichiers inattendue")
    for name in sorted(entries):
        file = folder / name
        if not file.is_file() or file.is_symlink():
            raise ValueError("Fichier local ordinaire requis")
        data = file.read_bytes()
        if name in RUNTIME:
            if sha256(data).hexdigest() != RUNTIME[name]:
                raise ValueError("Composant tiers différent de la référence vérifiée")
        elif not data.startswith(b"MZ") or PRIVATE.search(data) or PRIVATE.search(data.replace(b"\0", b"")):
            raise ValueError("Exécutable à contrôler avant partage")
    print("MSI SHA-256", sha256(msi.read_bytes()).hexdigest())


if __name__ == "__main__":
    check(Path("update-out"), Path(sys.argv[1]))
