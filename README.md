# <img src="assets/icon-256.png" width="40" height="40" alt="" align="absmiddle"> RustSteam

<!-- rustapps-community -->
[English](README.en.md) · [Site officiel](https://devnsanchez.github.io/RustApps/#RustSteam) · [Discussions](https://github.com/devnsanchez/RustApps/discussions) · [Signaler un bug](https://github.com/devnsanchez/RustSteam/issues/new?template=bug.md) · [Contribuer](CONTRIBUTING.md)
<!-- /rustapps-community -->

RustSteam est un **client Steam indépendant pour Windows x64**. Passez d’un compte à l’autre en gardant les préférences et la file de téléchargements de chaque profil. Certains jeux nécessitent le client Steam officiel.

[Bibliothèque et comptes](#comptes-et-compatibilité-des-jeux) · [Installation](#installation-et-mise-à-jour) · [Compilation](#compiler-sous-windows) · [Русский](README.ru.md)

![Bibliothèque RustSteam du profil Horizon avec les jeux installés à gauche et les jaquettes des jeux récents à droite](docs/apercus/bibliotheque.png)

*Bibliothèque de démonstration en thème sombre. Le profil fictif Horizon contient 24 jeux, dont 16 installés. La liste de gauche permet de retrouver un jeu par son nom.*

> Diffusion à revoir. Vérifiez les conditions de Valve avant de connecter un compte. La version du code peut différer des installateurs publiés. Vérifiez la signature de l’éditeur avant installation. [Sécurité](SECURITY.md) · [Données personnelles](PRIVACY.md)

## Suivre les téléchargements

Ouvrez **Gérer les téléchargements** en bas de la bibliothèque. Le débit réseau, l’activité du disque et le temps restant permettent de suivre le transfert de chaque jeu.

![File de téléchargement avec un jeu en cours, un en pause et un en préparation](docs/apercus/telechargements.png)

*Exemple avec des jeux fictifs. Passage Nord est en cours de téléchargement, Orbite est en pause et Vallée des dunes est en préparation.*

**Windows x64 · 1.0.11** · [Publications Windows](https://github.com/devnsanchez/RustSteam/releases/latest) · [Notes de maintenance et de restauration](ETAT-RUSTSTEAM.md)

Les transferts affichent le pourcentage à côté de l’activité. Les tailles inconnues restent masquées et le dernier octet doit être reçu avant l’affichage de 100 %.

Si Steam indique encore qu’un jeu fermé est en cours d’exécution, RustSteam vérifie aussi le jeu actif et les processus de son dossier avant de lancer la partie. Les jeux protégés par Easy Anti-Cheat utilisent toujours le client Steam officiel.

## Apparence et démarrage

RustSteam Desktop adopte le fond graphite, les panneaux et les commandes bleu clair de la suite RustApps. Il conserve la navigation bleue sur deux rangées, la liste compacte des jeux, les rangées de jaquettes et la barre des téléchargements de Steam. La manette bleue de l’icône Windows reprend la forme du logo monochrome des menus. Pour retrouver le style précédent, activez **RustSteam · Graphite** dans **Paramètres → Apparence**. Le style des profils se règle séparément dans **Paramètres → Bibliothèque**.

Le clic droit sur l’icône Windows donne accès aux cinq jeux récents du profil. Pour les jeux qui le nécessitent, RustSteam vérifie le compte sélectionné avant de passer par le client Steam officiel.

Ouvrez **RustSteam** depuis Démarrer. Avec l’option **Réduire dans la zone de notification**, la croix masque la fenêtre. Une session Steam connectée peut alors recevoir les messages et alertes autorisés. Cliquez sur l’icône près de l’horloge pour rouvrir RustSteam ou faites un clic droit pour choisir **Quitter RustSteam**.

Dans **Paramètres → Interface** ou **Compte** dans Big Picture, **Démarrer avec Windows** lance RustSteam à l’ouverture de votre session Windows. Ce choix est indépendant de la fermeture dans la zone de notification et du compte Steam. Il ne change pas lorsque vous passez d’un profil à l’autre. Les sessions de démonstration et les fenêtres de test séparées ne modifient pas le démarrage.

Au démarrage puis toutes les six heures, y compris dans la zone de notification, RustPilot vérifie les publications GitHub de RustSteam. Il vous avertit si une nouvelle version stable est disponible. La mise à jour nécessite votre accord.

Pour [mettre à jour cette édition Windows](docs/RustPilot.md), ouvrez le menu **RustSteam** ou **Paramètres → À propos**, puis choisissez **Mettre à jour**. RustSteam utilise l’assistant livré avec RustApps, puis la CLI RustPilot du compte. Une fois la mise à jour confirmée, l’assistant demande une fermeture normale, vérifie le MSI et relance le client. Les transferts et les jeux en cours empêchent la fermeture.

## Voir qui possède un jeu

Ouvrez la fiche du jeu dans la bibliothèque ou le magasin. La rubrique **Amis** indique qui possède le jeu, qui y joue en ce moment et le temps de jeu total partagé par chaque ami. Sélectionnez son nom pour ouvrir son profil. La rubrique est aussi disponible dans Big Picture.

Steam peut masquer le temps de jeu ou une bibliothèque entière. La mention **A déjà joué** signifie que Steam indique une partie passée sans confirmer la possession actuelle du jeu.

## Comptes et compatibilité des jeux

Dans **Paramètres → Bibliothèque**, activez **Lancer les jeux via le client Steam officiel** pour appliquer ce choix à tous les jeux Steam du profil. Quand cette option est désactivée, le réglage de chaque jeu reste disponible. Sous Windows, une détection d’anti-triche impose dans tous les cas le client officiel. Vérifiez le compte actif dans Steam et consultez la [description des modes de lancement](docs/steam-compatibility.md) si un jeu refuse de démarrer. Aucune compatibilité universelle n’est garantie.

RustSteam mémorise les jetons de connexion et les données Steam Guard dans le coffre du système. Si le coffre refuse l’enregistrement ou la relecture, la session en cours peut continuer. RustSteam affiche un avertissement et peut demander une nouvelle connexion au prochain démarrage. Il ne crée pas de copie en clair des nouveaux jetons.

Au démarrage, RustSteam tente de transférer vers le coffre les secrets des anciens fichiers de comptes. Sous Windows, si le transfert échoue, il tente de protéger sur place les anciens fichiers reconnus avec DPAPI pour l’utilisateur actuel, après vérification de leur relecture. Un fichier illisible ou une protection impossible peut laisser un original en clair. En cas d’avertissement, gardez le profil privé, déverrouillez le coffre et redémarrez RustSteam. Si le coffre et les anciens fichiers contiennent des valeurs différentes, RustSteam préserve les deux et suspend la migration. Les sauvegardes externes restent inchangées.

## Installation et mise à jour

L’installateur Windows par utilisateur place `ruststeam.exe` et ses composants dans `%LOCALAPPDATA%\Programs\RustSteam`. Pour installer une nouvelle version, attendez la fin des téléchargements et quittez le client via son menu. La croix peut le laisser actif dans la zone de notification.

Les chemins de stockage existants et l’identifiant de connexion RustPilot `aurora` restent compatibles. Le programme réutilise les comptes enregistrés et les préférences. Conservez les fichiers de configuration et les sauvegardes lors d’une mise à jour.

## Compiler sous Windows

Avec Rust stable MSVC x64 et les outils de compilation Visual C++, exécutez depuis la racine du dépôt les commandes suivantes.

```powershell
cargo build --locked --release -p ruststeam --bin ruststeam
cargo build --locked --release -p html_helper --bin ruststeam-html-helper
.\maintenance\Tests.ps1
```

[Build-Update.ps1](tools/Build-Update.ps1) prépare les deux exécutables du dossier `update-out`. [Build-Installer.ps1](tools/Build-Installer.ps1) ajoute les dépendances vérifiées et construit le MSI. Le préfixe de fichier `RustPilot-aurora-` est celui du canal historique de mise à jour.

Le logo monochrome se trouve dans [ruststeam.svg](crates/ui/assets/ruststeam.svg). Les fenêtres et la zone de notification utilisent [icon.svg](assets/icon.svg). Pour régénérer les ressources Windows, exécutez `cargo run -p ui --example icon_png -- target/icons` puis copiez `icon-256.png` et `icon.ico` dans `assets`.

## Origine et licences

RustSteam est une édition indépendante issue d’[Aurora 1.0.0-rc8](https://github.com/mollie2999/Aurora) et de [SteamInRust](https://github.com/madonchik123/SteamInRust). La [documentation du projet d’origine](docs/README-amont.md) décrit ses versions, captures et mesures historiques. Ses téléchargements correspondent au client d’origine.

[Licence MIT](LICENSE). Steam est une marque de Valve Corporation. RustSteam n’est pas affilié à Valve.
