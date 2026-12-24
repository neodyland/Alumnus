# Self-hosted sync

[Alumnus](../README.md) / Self-hosted sync

[Deployment](#deploy-with-docker-compose) · [Upgrades](#upgrades-and-compatibility) · [OIDC](#openid-connect) · [Team Vaults](#team-vaults) · [Configuration](#environment-variables) · [Backups](#database-backups)

The optional sync service (`alumnus-server`) is a single Rust binary backed by PostgreSQL. It supports administrator-created local accounts, OpenID Connect (PKCE `S256`), or both together.

Multi-architecture images (`linux/amd64` and `linux/arm64`) are published to GitHub Container Registry on every tagged release:

```sh
docker pull ghcr.io/neodyland/alumnus-server:latest
```

## Deploy with Docker Compose

For a preview release, set `ALUMNUS_SERVER_IMAGE` in `.env` to the matching prerelease image. See [Upgrades and compatibility](#upgrades-and-compatibility) for tag names.

From the repository root, copy the [Compose file](../compose.yml.example) and [environment template](../.env.example) on first setup.

```sh
cp compose.yml.example compose.yml
cp .env.example .env
```

Generate `POSTGRES_PASSWORD`, `ALUMNUS_CURSOR_SECRET`, `ALUMNUS_ADMIN_TOKEN`, and `ALUMNUS_SYNC_GENERATION` once and paste them into `.env`. Keep those values intact across container updates.

```sh
printf 'POSTGRES_PASSWORD=%s\nALUMNUS_CURSOR_SECRET=%s\nALUMNUS_ADMIN_TOKEN=%s\nALUMNUS_SYNC_GENERATION=%s\n' \
  "$(openssl rand -hex 32)" \
  "$(openssl rand -base64 32)" \
  "$(openssl rand -base64 32)" \
  "$(uuidgen)"
```

### Generate secrets with PowerShell

```powershell
$rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
$bytes = New-Object byte[] 32
$rng.GetBytes($bytes)
"POSTGRES_PASSWORD=$([BitConverter]::ToString($bytes).Replace('-', ''))"
$rng.GetBytes($bytes)
"ALUMNUS_CURSOR_SECRET=$([Convert]::ToBase64String($bytes))"
$rng.GetBytes($bytes)
"ALUMNUS_ADMIN_TOKEN=$([Convert]::ToBase64String($bytes))"
$rng.Dispose()
"ALUMNUS_SYNC_GENERATION=$([guid]::NewGuid())"
```

### Start the services

Start PostgreSQL and the sync API (add `--build` if you want to build locally from source instead of pulling from GHCR):

```sh
docker compose up -d
```

### Admin console

Open `http://127.0.0.1:8080/` on the server (or tunnel it with `ssh -L 8080:127.0.0.1:8080 user@server`) and unlock the admin console with `ALUMNUS_ADMIN_TOKEN` to create local users, disable or re-enable accounts, or configure OpenID Connect.

**OIDC users** lists accounts that have used this sync server, identified by issuer and subject. It does not query the provider's user directory. Expand a user to see their teams and roles, or open **Teams** to inspect each team's membership, including archived teams and local members. Both views are read-only. Use **Refresh** to load recent changes.

### HTTPS and desktop setup

Publish the API behind an HTTPS reverse proxy, keeping `/` and `/admin/*` restricted to your management network on public hosts. The example below forwards all paths and assumes you enforce those restrictions separately.

```caddyfile
sync.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

In the desktop app, open **Cloud sync**, enter `https://sync.example.com`, sign in, and unlock your **Personal Vault** with a recovery passphrase or recovery key.

## Transport security

The server uses Rustls with AWS-LC for OIDC and PostgreSQL TLS. It prefers the
hybrid post-quantum TLS 1.3 group `X25519MLKEM768` when the peer supports it.
Alumnus uses Argon2id for key derivation and constant-time comparisons for secrets.

## Upgrades and compatibility

The desktop app and sync server ship in lockstep under the same `vX.Y.Z` tag. Stable releases publish `:X.Y.Z`, `:X.Y`, and `:latest` to `ghcr.io/neodyland/alumnus-server` (replacing SemVer `+` metadata with `_`), while prereleases publish only `:X.Y.Z-prerelease` without moving `:X.Y` or `:latest`. Air-gapped deployments can also load the `alumnus-server-linux.tar.gz` archive attached to each GitHub Release.

Always update `alumnus-server` before updating desktop clients (`docker compose pull && docker compose up -d`). The record API checks the numeric `Alumnus-Sync-Format` header on each request. Update both the server and desktop clients when a release changes the record format. Incompatible versions stop syncing, and current clients indicate which side needs an update. SQLx migrations are append-only LF files.

### Local sign-in sessions

Local accounts receive a new access token and refresh token on every refresh.
Save the returned refresh token before the next request. The original 30-day
session deadline stays fixed. Reusing any spent refresh token revokes that
login, including its latest access token. Other logins remain active. Serialize
refreshes per session. If the response is lost, sign in again.

## OpenID Connect

The server loads signing keys on initialization and refreshes them every two
minutes. Unknown key IDs wait for any refresh in progress and never trigger a
network request. Publish a new signing key before using it and allow at least
one successful refresh on every instance.

Register a public native OIDC client with authorization code flow, PKCE `S256`, refresh tokens, and dynamic loopback ports for `http://127.0.0.1:<port>/callback`. Configure the provider to issue RS256 JWT access tokens for a dedicated sync API audience such as `alumnus-sync` using the same `sub` claim as the ID token.

Alumnus requests `offline_access` when the provider lists it in `scopes_supported`, so that desktop sign-ins outlive the browser session. Allow this scope for the client.

In Keycloak, add `http://127.0.0.1/callback` as a valid redirect URI, enable Standard Flow with PKCE `S256`, and attach an audience mapper for the sync API audience.

In Pocket ID, enable **Public client** and **PKCE**, add `http://127.0.0.1/callback`, create an API under **Administration -> APIs** (for example `https://sync.example.com`), grant **User-delegated access** to the client, and enter the resource URI without a trailing slash in both **Sync API audience** and **API resource** inside the Alumnus console ([callback wildcards](https://pocket-id.org/docs/advanced/callback-url-wildcards), [API setup](https://pocket-id.org/docs/guides/apis)).

## Team Vaults

Team Vault owners can issue 7-day one-time invite links for `editor` or `viewer` roles, which recipients paste into **Cloud sync**. Shared Team Vault host and group records are readable by the sync server. Owners can manage membership programmatically with `GET /v1/vaults/{vault}/members`, `PUT /v1/vaults/{vault}/members/{member}`, `DELETE /v1/vaults/{vault}/members/{member}`, and `DELETE /v1/vaults/{vault}/invites`. Server administrators can disable users from the console's **Disable / Enable** buttons or via `PUT /admin/users/{id}/disabled` with `{"disabled":true}`.

### Shared credentials

Under a Team Vault host's **Credentials → Credential storage**, owners and editors can choose **Personal** or **Team Vault**. SSH credentials entered directly in Personal mode remain on the device. Personal Identities remain in each member's own vault and are restored after signing in and unlocking it. Shared usernames, passwords, and software SSH keys are available to all active members when they are online. To enable shared storage, generate 32 random bytes as Base64 with `openssl rand -base64 32` and set `ALUMNUS_TEAM_CREDENTIAL_KEY` on every server instance. The server encrypts shared credentials before writing them to PostgreSQL and decrypts them for authenticated members. Keep the key with your backups in separate, protected secret storage.

Telnet has its own **Credential storage** setting. For synced hosts, the **Personal** option encrypts direct Telnet logins and Identity selections on the client and syncs them through the member's Personal Vault. Local hosts use local credentials and local Identities. Telnet uses the Identity's username and password only. To share a Telnet login, an owner or editor must explicitly select **Team Vault** and enter a separate username and password. The app always asks before sending saved login details because Telnet transmits them in plain text. Update the sync server and all clients before using Telnet sync.

### Rotate Team credential keys

New records include an authenticated key ID derived from the first 16 bytes
of the SHA-256 digest of the encryption key. The server also reads older
records without IDs. All instances must run a compatible version before any
writes in the new format. Avoid mixed-version deployments.

1. Stop all API instances and leave PostgreSQL running. Take a database
   backup and store the old keys separately. Schedule enough time for one
   transaction that locks the credential table against writes.
2. Set `ALUMNUS_TEAM_CREDENTIAL_PREVIOUS_KEYS` to the old key, followed by
   any earlier keys still in use, separated by commas. Generate a fresh
   `ALUMNUS_TEAM_CREDENTIAL_KEY` with `openssl rand -base64 32`. Update
   the environment on every instance and ensure Compose passes both variables.
3. Run the new server image once with the updated settings.

   ```sh
   docker compose run --rm --no-deps alumnus-server --rotate-team-credentials
   ```

   The binary also accepts `alumnus-server --rotate-team-credentials` directly.
   It validates all SSH and Telnet records, including archived vaults, and
   re-encrypts older records without changing revisions. Any unreadable row
   aborts the transaction. Check the configured keys before retrying.
4. After success, clear `ALUMNUS_TEAM_CREDENTIAL_PREVIOUS_KEYS` and run the
   same command again. Expect zero re-encrypted records. Restart the API
   instances with only the active key and take a new backup.

Rotation leaves existing dumps and backups unchanged. Keep old keys in
protected offline storage for as long as those backups must be restorable.
After a suspected leak, replace the affected SSH keys and passwords on the
hosts as well. Re-encryption cannot revoke copies of exposed credentials.

### Archiving

Owners can archive a Team Vault from **Cloud sync** and view or restore it under **Archived Team Vaults**. Archiving hides the vault from regular lists, keeps its saved records available to the owner, and suspends editing and member access. Use `PUT /v1/vaults/{vault}/archive` with `{"archived":true}` or `{"archived":false}` to change the state and `GET /v1/vaults?include_archived=true` to include the caller's archived vaults.

## Environment variables

| Variable | Description |
| --- | --- |
| `DATABASE_URL` | PostgreSQL connection URL (add `sslmode=verify-full` and a trusted CA for remote servers) |
| `ALUMNUS_CURSOR_SECRET` | At least 32 random bytes encoded as standard Base64 |
| `ALUMNUS_TEAM_CREDENTIAL_KEY` | Optional shared credential encryption key. Exactly 32 random bytes encoded as standard Base64 |
| `ALUMNUS_TEAM_CREDENTIAL_PREVIOUS_KEYS` | Optional comma-separated list of previous Base64 keys for [rotation](#rotate-team-credential-keys). Used only for decryption |
| `ALUMNUS_SYNC_GENERATION` | UUID shared across all server instances using the same database |
| `ALUMNUS_ADMIN_TOKEN` | Administrator key (at least 32 characters) enabling the web console at `/` |
| `ALUMNUS_ADMIN_CONFIG` | Saved OIDC config file (defaults to `alumnus-oidc.json` or `/var/lib/alumnus/oidc.json` in the container; overrides OIDC env vars) |
| `ALUMNUS_LISTEN` | Bind address (defaults to `127.0.0.1:8080` for the binary and `0.0.0.0:8080` in the container) |
| `ALUMNUS_TRUSTED_PROXY_IP` | Reverse proxy peer IP used to read `X-Forwarded-For` for per-client rate limiting |
| `ALUMNUS_OIDC_ISSUER` | Exact HTTPS issuer URL for access tokens |
| `ALUMNUS_OIDC_AUDIENCE` | Dedicated sync API audience, distinct from the desktop client ID |
| `ALUMNUS_OIDC_CLIENT_ID` | Public desktop OIDC client ID |
| `ALUMNUS_OIDC_JWKS_URL` | Optional HTTPS JWKS URL override (auto-discovered when omitted) |
| `ALUMNUS_OIDC_SCOPES` | Optional space-separated extra scopes |
| `ALUMNUS_OIDC_AUDIENCE_PARAM` | Optional provider-specific `audience` request parameter |
| `ALUMNUS_OIDC_RESOURCE` | Optional RFC 8707 resource URI |
| `RUST_LOG` | Server log filter (defaults to `info`) |
| `ALUMNUS_SERVER_IMAGE` | Optional Docker Compose image override (for example `ghcr.io/neodyland/alumnus-server:0.1.0`) |
| `ALUMNUS_PORT` | Host loopback port mapped by Docker Compose (defaults to `8080`) |

Process and database health checks are exposed at `/health/live` and `/health/ready`.

## Database backups

Use tools that match the PostgreSQL major version.

```sh
pg_dump --format=custom --file=alumnus.dump "$DATABASE_URL"

pg_restore --exit-on-error --no-owner --no-privileges \
  --dbname="$RESTORE_DATABASE_URL" alumnus.dump
```

After a restore, assign a freshly generated `ALUMNUS_SYNC_GENERATION` UUID across all server instances before reopening traffic so clients fetch a fresh snapshot and reconcile pending local edits.

## Integration tests

Run the PostgreSQL integration suite against a test instance whose role can create temporary databases:

```sh
DATABASE_URL=postgres://postgres:password@127.0.0.1:5432/postgres \
  cargo test --locked -p alumnus-server -- --include-ignored
```
