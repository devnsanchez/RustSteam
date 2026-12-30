<!-- rustapps-community -->
# Contribuer à RustSteam · Contributing to RustSteam

[Français](#français) · [English](#english) · [GitHub Discussions](https://github.com/devnsanchez/RustApps/discussions)

## Français

**Une première contribution sans installation** — Sur [la file de démonstration](docs/apercus/telechargements.png), comment distinguez-vous une pause d’une préparation ? [Partagez votre réponse](https://github.com/devnsanchez/RustApps/discussions) en citant RustSteam. Vous pouvez aussi proposer une correction de traduction ou décrire un obstacle d’accessibilité.

- Pour un problème reproductible, [vérifiez les tickets existants](https://github.com/devnsanchez/RustSteam/issues), puis [signalez le bug](https://github.com/devnsanchez/RustSteam/issues/new?template=bug.md). Pour une amélioration précise, [décrivez votre idée](https://github.com/devnsanchez/RustSteam/issues/new?template=idea.md).
- Pour une faille ou une fuite de données, suivez [la procédure privée](SECURITY.md). Les tickets et discussions sont publics. Utilisez des exemples fictifs, sans profil, adresse personnelle, identifiant, secret ni journal brut.
- Pour modifier le projet, créez une branche depuis la branche principale à jour. Limitez la demande de fusion à un sujet. Reliez le ticket, expliquez le résultat attendu et indiquez les [vérifications adaptées](README.md#compiler-sous-windows) effectuées ou restant à faire. Pour une correction du code, ajoutez si possible un test de régression.

## English

**A first contribution without installing** — In the [sample queue](docs/apercus/telechargements.png), how can you distinguish a paused transfer from one being prepared? [Share your answer](https://github.com/devnsanchez/RustApps/discussions) and mention RustSteam. Translation corrections and accessibility feedback are welcome too.

- For a reproducible problem, [search existing issues](https://github.com/devnsanchez/RustSteam/issues) and [report the bug](https://github.com/devnsanchez/RustSteam/issues/new?template=bug.md). For a specific improvement, [describe your idea](https://github.com/devnsanchez/RustSteam/issues/new?template=idea.md).
- Report vulnerabilities and data leaks [privately](SECURITY.md). Issues and discussions are public. Use fictional examples and omit profiles, personal addresses, identifiers, secrets and raw logs.
- Start a branch from the latest default branch. Keep each pull request focused on one change. Link the issue, explain the expected outcome and list the [checks](README.md#compiler-sous-windows) you ran or skipped. Include a regression test for bug fixes where possible.
<!-- /rustapps-community -->

# Contributing to RustSteam

Thanks for helping! A few things keep the project easy to work on.

## Pull requests

- **Title = changelog line.** Start it with a type, then say what changes for
  the user:
  - `feat: show player counts on game pages` (new feature, next minor version)
  - `fix: friends list no longer jumps when someone comes online`
  - `perf:`, `ui:`, `i18n:` (translations), `docs:`, `chore:`, `ci:`, `refactor:`, `test:`
  - Add `!` for breaking changes: `feat!: …`
- PRs are **squash-merged**, so the title is what ends up in the history.
- Use the Windows verification steps in [README.md](README.md) before publishing.
- The Windows packaging workflow publishes an MSI on eligible pushes to the main branch of the configured repository.

## Code

- Rust 2024, stable toolchain (see `rust-toolchain.toml`). `cargo run -p ruststeam -- --demo`
  runs the app with sample data, no sign-in needed.
- Every user-visible string goes through `t!("…")`, with a Russian line in
  `crates/i18n/locales/ru.toml`. `cargo test -p i18n` lists missing ones.
- Never add anything that touches games' anti-cheat. Games with VAC, EAC or
  BattlEye always run through the official Steam client.
- Payments stay on Steam's website.

## Translations

Copy `crates/i18n/locales/ru.toml`, translate the right-hand side, and add a
`Lang` variant in `crates/i18n/src/lib.rs`.
