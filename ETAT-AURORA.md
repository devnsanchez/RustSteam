# Aurora Multi-comptes • État validé du 26 décembre 2026

## Mise à jour locale du 26 décembre 2026 • Zone de notification

Avec « Réduire dans la zone de notification » activé, la croix masque Aurora depuis la bibliothèque, le choix du compte et la reconnexion. Un clic gauche sur l’icône rouvre la fenêtre. Un clic droit donne accès à « Quitter Aurora ». La confirmation de sortie pendant un téléchargement reste active. Les alertes Steam nécessitent une session connectée.

La version installée transmet à Windows les messages autorisés, les notifications Steam et les résultats des téléchargements lorsque la fenêtre est masquée. Les réglages de messages et de notifications restent indépendants. En jeu, la superposition intégrée conserve ses alertes.

L’exécutable de cette mise à jour a pour SHA-256 `0647922523FD5FEF3A80C9D077F5B313DDB51D48D17D9742B5637A41A0318991`. L’archive `Sauvegardes\Aurora-Multi-comptes-2026-12-26-tray.zip` contient le programme et deux correctifs. Utiliser `Aurora-Multi-comptes.patch` sur la rc8 officielle ou `Aurora-Tray.patch` sur la personnalisation ci-dessous. Les deux chemins reproduisent l’arbre Git `28203761040d36a5e8962a142bc443e79476ffd5`. Pour un portage avec le script historique, appliquer aussi le correctif incrémental après la personnalisation.

Les 74 tests de maintenance sélectionnés ont réussi. L’essai Windows avec une session fictive a couvert le masquage, la réouverture, la fermeture depuis une fenêtre réduite, le menu et la sortie. Windows a accepté la notification de test. L’essai a vérifié qu’un message désactivé ne crée aucune alerte. Il n’a pas utilisé de vrai message Steam.

## Point de restauration antérieur

L'utilisateur a confirmé que cette version fonctionne. Repartir de cet état pour les mises à jour Windows. Le programme installé se trouve dans `C:\Program Files\Aurora Multi-comptes`. Ce document est la référence de maintenance.

## Repères

| Élément | Valeur |
|---|---|
| Source | [Aurora v1.0.0-rc8](https://github.com/mollie2999/Aurora/releases/tag/v1.0.0-rc8) |
| Base Git officielle | `aff44337c2c3564eda045cc3d9543d1128e14b4e` |
| Personnalisation | `aurora-multi-2026-12-26-rc8` • `cb413e856fe91d80d71a54098846962b0c411cd7` |
| Arbre Git personnalisé | `6b8dac2e77bc1644657665533710573f631a82ce` |
| Étendue | 36 fichiers, 5 125 lignes ajoutées et 495 retirées |
| SHA-256 de `aurora.exe` | `563C2993A632F1247826784BBFC082E8786B9C7B7060EFB01421281BBC0AB8C5` |
| Sauvegarde locale | `Sauvegardes\Aurora-Multi-comptes-2026-12-26-rc8.zip` et son empreinte |

Le dépôt principal contient les sources de bureau. La balise de personnalisation désigne exactement le code validé. Le commit suivant ajoute la documentation et les scripts. L'historique Git commence à la révision officielle rc8. Aucune publication ou mise à niveau automatique n'est configurée par ce point de restauration.

## Restaurer la version validée

1. Extraire l'archive dans un dossier vide. Exécuter `pwsh -File .\Verifier.ps1` à sa racine. Le contrôle compare les fichiers au manifeste et ne lance aucun programme de jeu. Avec `-Installation`, il compare aussi les neuf fichiers de Program Files.
2. Pour retrouver le code, la copie `Sources` est directement lisible. Pour retrouver aussi Git, utiliser `git clone --no-local .\Depot.git .\Aurora-restaure` depuis le dossier extrait. Vérifier la balise personnalisée avec `git -C .\Aurora-restaure rev-parse aurora-multi-2026-12-26-rc8`.
3. Pour restaurer le programme, vérifier le dossier ciblé, faire une copie de la version qui s'y trouve, fermer Aurora par **Aurora → Quitter** après la fin des écritures, puis recopier les neuf fichiers de `Application` ensemble. Ne pas supprimer le contenu du dossier. Vérifier les raccourcis du Bureau et de la barre des tâches ainsi que l'empreinte de l'exécutable. Une autorisation Windows peut être nécessaire dans Program Files.
4. Si seul le correctif est utilisé, partir d'une copie propre de la base officielle indiquée. Vérifier avec `git apply --check --index <chemin-du-correctif>` puis appliquer avec `git apply --index <chemin-du-correctif>`. Sur la base exacte, `git write-tree` doit produire l'arbre indiqué ci-dessus.

Le ZIP contient le programme, son code, les outils de maintenance, les licences et le rapport de vérification. Il exclut comptes, sessions, identifiants personnels, préférences privées, fichiers de jeux, fichiers partiels et caches de compilation. Les outils Rust et les dépendances téléchargées par Cargo restent nécessaires pour compiler.

## Adapter une nouvelle version

1. Contrôler `git status --short` et l'installation réelle. Si des modifications sont arrivées depuis cette référence, les sauvegarder et les examiner avant de continuer. Garder la version validée disponible. Vérifier la provenance et le tag de la nouvelle version. Le dépôt de référence est `https://github.com/mollie2999/Aurora.git`.
2. Récupérer uniquement la nouvelle révision dans une référence séparée, sans modifier la branche de travail. Exemple PowerShell, après avoir défini `$version` sur un tag officiel vérifié.

```powershell
git fetch --no-tags --depth=1 https://github.com/mollie2999/Aurora.git "refs/tags/$version"
git diff --stat v1.0.0-rc8 FETCH_HEAD
.\maintenance\Preparer-Portage.ps1 -Revision FETCH_HEAD -Destination "..\Aurora-portage-$version"
```

3. Le script crée un dépôt indépendant, applique le commit de personnalisation par fusion à trois voies et laisse les changements à relire dans l'index. En cas de conflit, il s'arrête dans ce nouveau dossier. Examiner `git status`, `git diff --cc` et `git diff --cached`. Intégrer le comportement voulu avec les nouvelles API. Éviter les doublons si Aurora a repris une fonction. Aucune compilation ou installation n'est automatique.
4. Utiliser les scripts de la référence depuis le dépôt principal et compiler dans le dossier préparé. Pour la rc8, l'environnement vérifié était Windows x64, Visual C++ MSVC, Rust et Cargo 1.101.0, cible `x86_64-pc-windows-msvc`. Respecter les éventuelles évolutions du fichier `rust-toolchain.toml`, de `Cargo.lock` et des dépendances `vendor` de la prochaine version.

```powershell
$env:CARGO_PROFILE_RELEASE_LTO = 'off'
$env:CARGO_PROFILE_RELEASE_OPT_LEVEL = '2'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '16'
$env:CARGO_BUILD_JOBS = '8'
.\maintenance\Tests.ps1 -Sources "..\Aurora-portage-$version"
Push-Location "..\Aurora-portage-$version"
try { cargo build --locked --release -p aurora } finally { Pop-Location }
```

5. Vérifier les résultats et le nombre de tests. Les noms peuvent changer. Le 26 décembre, la sélection de maintenance a réussi 73 tests, répartis en 3 pour le moteur de transfert, 27 pour le client, 38 pour l'interface et 5 pour les traductions. L'option `-HorsLigne` de `Tests.ps1` suppose les dépendances déjà en cache. Les contrôles locaux ignorés par défaut sont distincts et ne sont pas déclenchés par ce script.
6. Préparer l'exécutable et les composants auxiliaires correspondant à la **même version** dans un dossier de prévisualisation. Examiner `xtask/src/main.rs` et `apps/desktop/src/updater.rs`. La distribution rc8 installée est portable, sans `uninstall.exe`. Une installation standard ultérieure peut remplacer les personnalisations. Ne pas reprendre aveuglément les anciennes DLL.
7. Tester les fonctions ci-dessous. Avant tout déploiement, vérifier les jeux lancés et les écritures. Garder les anciennes files et progressions. Après validation, créer une nouvelle balise, consigner le nouveau couple base et commit, actualiser les scripts et le manifeste puis produire une nouvelle archive. Conserver cette rc8 et sa balise.

## Fonctions à préserver

| Fonction | Fichiers à revoir | Vérification |
|---|---|---|
| Comptes et activité | `apps/desktop/src/accounts.rs`, `login.rs`, `profile_activity.rs`, `profile_titles.rs`, `app/profile_settings.rs`, `app.rs` | Sélection, préférences par SteamID et déconnexion. Ouvrir « Mes comptes » après le changement et tester le défilement et les échelles de 100 à 200 %. |
| Transferts | `crates/client/src/{session,transfers,download,state}.rs`, `crates/depot/src/install.rs`, `apps/desktop/src/builtin/downloads.rs` | Pause manuelle, reprise, bascule A → B → A. Attendre la fin des écritures, conserver les fichiers partiels et la pause manuelle. Ne jamais présenter la file de A à B. |
| Clic droit Windows | `apps/desktop/src/{recent,links,tray,main}.rs`, `recent/windows_list.rs`, `apps/desktop/Cargo.toml` | Cinq jeux récents du profil, jeux cachés exclus, menu près de l'horloge, bibliothèque et téléchargements. Tester Aurora fermé, ouvert ou masqué. Attendre le choix du profil avant le lancement. |
| Steam officiel | `crates/client/src/launch.rs`, `launch/official_windows.rs`, `session.rs`, `apps/desktop/src/builtin/library.rs` et `library_props.rs` | Pour les protections détectées et « Toujours lancer avec Steam officiel », vérifier le processus officiel et le SteamID du profil avant de lancer. En cas de doute, arrêter la demande. Laisser Steam gérer l'authentification. Restaurer les préférences temporaires à sa fermeture. |
| Langues et intégration | `crates/i18n/locales`, `shell.rs`, `bigpicture/mod.rs`, `overlay.rs` | Français, cohérence des quatre traductions, raccourcis et gestion d'une instance déjà ouverte. |

Les protections sont détectées par les métadonnées, les marqueurs locaux et une liste complémentaire. Cette liste devra évoluer. L'option de lancement officiel par jeu et par profil permet de couvrir les titres non reconnus.

## Données à conserver sur le PC

Les préférences de l'interface sont dans `%APPDATA%\AuroraMulti`. Les comptes et les files `downloads-*.json` sont gérés sous `%APPDATA%\SteamInRust\SteamInRust\config`. Les dossiers de bibliothèques Steam et les fichiers de connexion de Steam restent indépendants de cet instantané. Garder ces emplacements intacts lors du remplacement de l'application. Ne jamais joindre leurs contenus à un dépôt ou à la sauvegarde technique.

## Éléments de preuve

La rc8 d'origine et le correctif ont reproduit exactement l'arbre Git personnalisé. L'essai de portage sur une modification fictive indépendante a conservé celle-ci. Une modification concurrente du fichier `recent.rs` a bien arrêté le script dans le dossier d'essai. Ces contrôles ne présument pas de la compatibilité avec une version future.

Le rapport `Verification-Aurora.txt` documente séparément les essais d'installation du 26 décembre, notamment le démarrage réel de Steam sur le compte sélectionné et la restauration de la préférence après fermeture. Aucun jeu n'a été lancé lors de la création de cette sauvegarde.
