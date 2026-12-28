# Pilotage local de RustSteam

## Mettre à jour RustSteam sous Windows

Au démarrage normal, RustSteam demande à RustPilot de vérifier les mises à jour GitHub en arrière-plan. Seul le processus enfant reçoit `RUSTPILOT_UPDATE_STARTUP=1`. Une nouvelle version disponible peut ainsi être proposée sans ouvrir de console ni ralentir la connexion. Les sessions de démonstration et de test restent indépendantes.

GitHub Actions construit `ruststeam.exe` et `ruststeam-html-helper.exe` avec [Build-Update.ps1](../tools/Build-Update.ps1) pour les installations Windows x64. L’utilisateur n’a besoin ni de Rust ni de Cargo. L’installateur vérifie les composants repris de la version d’origine.

Dans le menu RustSteam ou dans les paramètres, rubrique « À propos », choisir « Vérifier les mises à jour ». RustSteam lance `%USERPROFILE%\.cargo\bin\rustpilot.exe update aurora`. L’ouverture de l’assistant demande une confirmation distincte pour l’installation. Quitter RustSteam normalement une fois les transferts, sauvegardes et jeux terminés. La fermeture vers la zone de notification laisse le programme actif.

Si RustPilot est indisponible, le bouton GitHub ouvre la page du [dernier installateur de RustSteam](https://github.com/devnsanchez/RustSteam/releases/latest). Sous Windows, cette édition ignore les installateurs en attente du client d’origine. Les autres plateformes conservent leur mécanisme de mise à jour.

Le nom de canal `aurora` reste stable pour les installations existantes. L’application Windows se trouve dans `%LOCALAPPDATA%\Programs\RustSteam\ruststeam.exe`.

## Canal local

Le binaire Windows normal expose les commandes de [rustpilot.json](../rustpilot.json) à RustPilot. Le mode démo et les fenêtres de test `--separate` ne prennent pas possession du canal. Le transport est un tube nommé local limité à la session Windows. Chaque commande rejoint la boucle de l’application, y compris lorsque le client est réduit dans la zone de notification.

## Utilisation

Consulter `state` pour savoir si le compte est connecté, si la bibliothèque est chargée ou si un jeu ou transfert est actif. Les changements qui renvoient `pending: true` sont transmis au moteur asynchrone. Contrôler leur effet avec la commande de lecture correspondante. Une réponse d’acceptation ne garantit pas la réussite de la requête distante. Pendant un changement de compte, attendre que `switching` soit faux et vérifier le SteamID du profil actif avant les autres commandes.

| Objectif | Commande | Arguments JSON |
| --- | --- | --- |
| Examiner les profils | `accounts.list` | `{}` |
| Choisir un compte mémorisé | `accounts.switch` | `{"steam_id":"76561198000000000"}` |
| Chercher un jeu installé | `library.list` | `{"query":"portal","installed":true,"limit":10}` |
| Voir les propriétés d’un jeu | `game.info` | `{"app_id":620}` |
| Examiner les transferts | `downloads.list` | `{}` |
| Suspendre ce téléchargement | `downloads.pause` | `{"app_id":620}` |
| Le reprendre | `downloads.resume` | `{"app_id":620}` |
| Déplacer une entrée en tête de file | `downloads.move` | `{"app_id":620,"position":1}` |
| Modifier uniquement la limite de débit | `downloads.configure` | `{"limit_bandwidth":true,"limit_kbps":10000}` |
| Définir les alertes et la réduction en arrière-plan | `preferences.set` | `{"toast_notifications":true,"close_to_tray":true}` |

Les identifiants de compte et de notification sont des chaînes décimales. Les numéros d’application Steam sont des entiers. Les identifiants de ce tableau sont fictifs ou donnés en exemple. Les listes paginées renvoient `next`, qui devient l’argument `offset` de la page suivante. Une valeur nulle indique la fin.

## Limites et contrôle

- Les changements de profil empruntent la même logique de sauvegarde des files que le sélecteur. Les téléchargements, jeux, sauvegardes et vérifications bloquent la fermeture par `app.quit`.
- Les recherches de boutique passent par les filtres du profil. Relancer la même requête pendant le chargement du résultat.
- Les commandes de jeu utilisent les entrées de la bibliothèque du compte courant et les répertoires déjà connus du client. L’arrêt d’un jeu et l’annulation d’un transfert exigent `confirm: true`.
- L’accès aux comptes se limite aux profils mémorisés. Les demandes Steam Guard et les avertissements natifs du jeu restent en vigueur. Aucune commande ne fournit de jeton, de mot de passe, de ligne de commande ou de chemin d’exécutable. Les achats, les suppressions de sauvegardes, les transactions et l’envoi de messages ne sont pas exposés.
- Les préférences sont conservées par le cycle normal d’enregistrement de RustSteam. Les réglages de bibliothèque et de téléchargement restent associés au SteamID connecté.

## Validation hors interface

Depuis la racine du dépôt, ces commandes compilent le client et lancent uniquement les tests unitaires de l’adaptateur. Elles ne démarrent pas RustSteam ni Steam.

```powershell
$env:CARGO_PROFILE_RELEASE_LTO = 'off'
$env:CARGO_PROFILE_RELEASE_OPT_LEVEL = '2'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '16'
cargo build --offline --release --locked -p ruststeam --bin ruststeam -j 3
cargo test --offline --release --locked -p ruststeam --bin ruststeam -j 3 -- app::pilot::tests:: --test-threads=1
```

Le catalogue est inclus dans le binaire pour valider les paramètres même en cas d’appel direct au canal. Après une modification de contrat, reconstruire le client et actualiser également le catalogue de RustPilot.
