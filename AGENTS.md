# voice-hub

Self-hosted persistent voice rooms with web and desktop clients. See [README.md](README.md) for setup and downloads.

Add a rule here only when an agent makes a mistake on clean code and a better name, type,
structure, lint rule, hook or test cannot prevent it. Don't repeat what the code, manifests
or `README.md` already say.

## Documentation

- Keep `README.md` short. Introduce the project, point to requirements and ADRs, and cover what
  the code and manifests don't show, such as external services, environment variables and deployment.
- Keep each fact in one place and link to it elsewhere. Update docs in the same commit as the behavior.
- Document the current state. Keep plans, history, TODOs on shipped features, model names and
  personal tools or workflows out of project docs.

## Code and dependencies

- Ask before adding fields, values or behavior outside the requirements or specs.
- Check built-ins and installed packages first. Pin versions exactly, container images by digest
  and GitHub Actions by commit SHA.
- Adopt releases at least 7 days old, including transitive dependencies. Use younger releases
  only to fix an actively exploited vulnerability or with explicit owner approval.

## Security and git

- Treat the repository, commits, issues and PRs as visible beyond you. Keep secrets, `.env`
  contents, credentials, personal data, private notes, dotfiles and agent config out of them.
  Use `~` or relative paths for home paths and placeholders or env config for real hosts,
  IP addresses and domains.
- Use English for code, docs and commits. Follow conventional commits (`feat:`, `fix:`,
  `docs:`, `refactor:`, `chore:`).

## Env naming

| Tier | Prefix |
| --- | --- |
| App-level | `APP_*` |
| Subsystem (≥2 vars) | `<DOMAIN>_*` |
| Infra context | No prefix (`IMAGE_TAG`, `PUBLIC_IP`) |

Name range pairs `<NAME>_MIN` and `<NAME>_MAX`. Required variables have no defaults and fail fast
on startup. Pass secrets only via environment variables.

## Deploy (server)

- On matching pushes to `main`, `build.yml` publishes the `voice-hub-app` image tagged by commit
  SHA and rolls it out through the reusable `deploy.yml` in `vibes-group/deploy`.
- Caddy routes HTTPS and WSS to `voice-hub-app:8080`. UDP ports `3478`, `10101-10200` and
  `49160-49199` reach the app directly for TURN and media.
- The reusable workflow reads organization secrets `DEPLOY_HOST`, `DEPLOY_SSH_KEY` and
  `DEPLOY_HOST_KEY`. The organization secret `VOICE_HUB_HOST` provides `APP_HOSTNAME`.
- Set `APP_ADMIN_PASSWORD_HASH` as a repo secret using the Argon2id hash from
  [hashpass](backend/src/bin/hashpass.rs). Keep plaintext out of the repo and its secrets.

## Desktop releases

- Tauri clients update through `tauri-plugin-updater` from `/desktop/latest.json` on their own
  server. The release workflow mirrors signed artifacts there from GitHub Releases. Use GitHub
  Releases for manual downloads.
- On matching pushes to `main`, including changes under `src-tauri/`,
  [auto-tag-desktop.yml](.github/workflows/auto-tag-desktop.yml) creates the tag and triggers
  `release-desktop.yml`. The bot bumps patch when the current version already has a tag.
  For a minor or major release, bump the version in `tauri.conf.json`, `Cargo.toml` and
  `Cargo.lock` under `src-tauri/` together. The bot tags the untagged version as given.
- Bootstrap signing with `cargo tauri signer generate -w <key-path>` and an empty password.
  Commit the public key in `plugins.updater.pubkey` in `tauri.conf.json`. Store the private key
  in the `updates` environment secret `TAURI_SIGNING_PRIVATE_KEY`.
- Let the auto-tag bot create desktop tags. Use positive `paths` filters in workflows.
  `paths-ignore` can cause unintended runs and auto-tag loops. `release-desktop.yml` groups
  `feat`, `fix` and `perf` commits and filters out automatic `chore(desktop): bump` commits.
