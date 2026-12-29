# RustSteam pour Windows

## Édition 1.0.3

La première ouverture active RustSteam Desktop et les profils de style Steam si l’interface standard était utilisée. Les thèmes tiers sélectionnés et les thèmes volontairement supprimés restent respectés. La préférence de présentation est enregistrée pour pouvoir changer de style ensuite. Les tons bleu nuit, le nouveau logo à bielle et le R remplacent le monogramme cuivre de la version 1.0.2.

RustSteam reprend l’édition multi-comptes. Le programme s’installe dans `%LOCALAPPDATA%\Programs\RustSteam`. Le MSI conserve le code de mise à niveau `{53A789D8-506E-56F5-9BF6-8F2FB6AEC513}`. Le nom de fichier des publications automatiques conserve le préfixe `RustPilot-aurora-`, utilisé par le gestionnaire de mises à jour.

Les éléments visibles de l’application portent le nom RustSteam. Le monogramme monochrome est intégré dans les menus. Le dessin en couleur de [l’icône](assets/icon.svg) est repris par le programme, l’auxiliaire de connexion, les fenêtres, la zone de notification et l’installateur. Les dix tailles du fichier ICO vont de 16 à 256 pixels.

## Compatibilité

- Les préférences existantes de l’interface restent dans `%APPDATA%\AuroraMulti\data\app.ron`. Le moteur conserve son emplacement `%APPDATA%\SteamInRust\SteamInRust\config`. Ces données sont privées et ne font pas partie du paquet.
- Les noms historiques d’options, de sauvegardes et de protocoles restent lisibles. Le préréglage de couleurs accepte son ancien nom. Les thèmes fournis ont un numéro de version supérieur pour que les installations existantes reçoivent leurs nouveaux libellés.
- Le canal de commande reste `aurora`. Utiliser `rustpilot status aurora`, puis `rustpilot list aurora`. Une ancienne session peut rester connectée pendant la préparation de la nouvelle version. La fermeture vers la zone de notification reste active si elle a été choisie.
- Les DLL x64 et x86 de la version de référence utilisent la variable de compatibilité `AURORA_HTML_HELPER` pour trouver `ruststeam-html-helper.exe`. Garder les deux exécutables et les composants fournis ensemble.

## Maintenance

Sur GitHub, les branches `validation/ruststeam-*` testent et construisent le paquet Windows sans le publier. Le contrôle vérifie les noms des deux exécutables, refuse les chemins de profil Windows puis compare les huit fichiers extraits du MSI et son icône à leurs sources. Sur [RustSteam](https://github.com/devnsanchez/RustSteam), le workflow **Paquet Windows** contrôle le MSI sur `main` sans le publier. Un déclenchement manuel avec certificat configuré peut préparer un brouillon signé. Le workflow historique ne publie plus de paquet. Les modifications limitées à la documentation ne déclenchent pas de compilation. Une version déjà publiée ou dépassée est ignorée.

Les [instructions de compilation](README.md) et [tests isolés](maintenance/Tests.ps1) correspondent à cette édition. La procédure de portage de la [version historique](ETAT-AURORA.md) ne contient pas les changements de RustSteam. Pour préparer une nouvelle révision, préserver d’abord les sources de travail, les ressources et les fichiers non suivis, puis reporter les changements dans un dossier indépendant. Garder les profils et les téléchargements à leur emplacement.

Avant de revenir à une version antérieure, terminer les jeux et les transferts, puis quitter le client via son menu. Conserver les deux exécutables et les dépendances de chaque version séparément. Une installation Rustyard ou une ancienne copie portable dans Program Files peut exister sur le même PC.
