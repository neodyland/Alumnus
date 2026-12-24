# Alumnus backup file format

Versions 1 and 2. Implemented in `crates/alumnus-client-core/src/backup/`.

An Alumnus backup holds the records of one library (the local library or one cloud vault): hosts,
groups, snippets, snippet packages and port forwarding rules. It can also hold the saved passwords
and SSH keys of those hosts, along with device-private SSH usernames. These values are encrypted
under a passphrase the user chooses at export time.

The Export section of the Import / Export page writes these files. The "Alumnus backup" source on
the same page reads them.

## File

A backup is one UTF-8 JSON document. Alumnus suggests the name
`alumnus-backup-<library>-<YYYY-MM-DD>.alumnus.json`. `<library>` is the library's name in
lowercase, with each run of characters that are not letters or digits replaced by one `-`.
A name that ends up empty becomes `library`.

Alumnus reads and writes files up to 16 MiB (16,777,216 bytes). An exported library must contain
at most 1,024 records.

Alumnus writes a backup through a temporary file in the target directory and then renames it into
place. The path therefore holds either its old content or the complete backup. On Unix the file is
created with mode `0600`.

```json
{
  "format": "alumnus-backup",
  "version": 1,
  "created_at": "2026-12-08T05:12:44Z",
  "library": "On this device",
  "documents": [
    { "kind": "group", "id": "6f1c…", "name": "Production" },
    {
      "kind": "profile",
      "id": "0b9e…",
      "name": "web-1",
      "host": "web-1.example.com",
      "username": "deploy",
      "group_id": "6f1c…"
    }
  ],
  "secrets": null
}
```

| Field        | Type             | Meaning                                                              |
| ------------ | ---------------- | -------------------------------------------------------------------- |
| `format`     | string           | Always `"alumnus-backup"`.                                           |
| `version`    | integer          | `1` or `2`. See [Compatibility](#compatibility).                       |
| `created_at` | string           | Export time in UTC, as `YYYY-MM-DDTHH:MM:SSZ`.                       |
| `library`    | string           | Display name of the exported library. Informational only.            |
| `documents`  | array            | The library's records. See [Documents](#documents).                  |
| `secrets`    | object or `null` | Encrypted passwords and keys, or `null`. See [Secrets](#secrets).    |

Unknown fields are rejected at the top level, in `secrets`, in `secrets.kdf` and in every document.
A reader checks `format` and `version` first. A file whose `format` differs is "not an Alumnus
backup". A file with an unknown `version` is "made by an unsupported version of Alumnus". A later
format that is incompatible must change `version`.

## Documents

Each entry of `documents` is an `alumnus_sync_protocol::Document`. Cloud sync stores records in the
same shape. The variant is chosen by a `kind` field, and the definition in
`crates/alumnus-sync-protocol/src/lib.rs` is the authority on every field. A backup contains these
kinds:

| `kind`            | Record                | References it carries                                                         |
| ----------------- | --------------------- | ----------------------------------------------------------------------------- |
| `profile`         | A host                | `group_id`, `jump_hosts[]`, `terminal.startup_snippet`                        |
| `group`           | A host group          | `parent_id`, `settings.jump_hosts[]`, `settings.startup_snippet`              |
| `snippet`         | A snippet             | `package_id`, `targets[]`                                                     |
| `snippet_package` | A snippet package     | none                                                                          |
| `forwarding_rule` | A port forwarding rule | `ssh_host`                                                                   |

Every reference is the `id` of another document in the same backup.

The export leaves two kinds of record out:

- `credential` records. Host passwords and keys travel only in `secrets`.
- `encrypted` records. These are cloud records the exporting device could not decrypt. Each one is
  counted as "not exported".

A group's `settings.identity` points at a credential record, which the backup does not carry, so the
export clears it. Each cleared identity is also counted as "not exported".

## Secrets

`secrets` is `null` when the user exported without "Include passwords and keys". Otherwise it is:

```json
{
  "kdf": {
    "algorithm": "argon2id",
    "m": 65536,
    "t": 3,
    "p": 1,
    "salt": "<base64, 16 bytes>"
  },
  "nonce": "<base64, 12 bytes>",
  "ciphertext": "<base64>"
}
```

All base64 is the standard alphabet with padding (RFC 4648 §4).

### Key derivation

The 32-byte encryption key is Argon2id (version 0x13) of the passphrase's UTF-8 bytes. It uses the
salt and the cost parameters in `kdf`: `m` is memory in KiB, `t` is the number of iterations and `p`
is the parallelism.

Alumnus exports with `m = 65536` (64 MiB), `t = 3`, `p = 1` and a fresh random 16-byte salt for
every file. A reader rejects the file as malformed before it runs the derivation if any of these
hold:

- `algorithm` is not `"argon2id"`.
- The salt is shorter than 16 bytes or longer than 64.
- `m` is greater than 262,144 (256 MiB).
- `t` is greater than 8 or `p` is greater than 4.

These limits stop a crafted file from making the importer use unbounded memory or time.

### Encryption

The secrets are sealed with AES-256-GCM. The inputs are:

- **Key:** the derived key.
- **Nonce:** `nonce`, 12 random bytes, fresh for every file.
- **Associated data:** the SHA-256 digest (32 raw bytes) of the `documents` array serialized as
  compact JSON. See [Binding](#binding-secrets-to-documents).
- **Plaintext:** the compact JSON of the secrets payload below.

`ciphertext` is the GCM ciphertext followed by the 16-byte authentication tag.

Opening the secrets can fail in three ways: the passphrase is wrong, the ciphertext was changed, or
`documents` was changed. GCM cannot tell these apart, so a reader reports all three as one error,
"The passphrase is wrong, or the backup was changed after export".

### Binding secrets to documents

The associated data ties the secrets to the exact documents they were exported with. That stops
someone from moving a password to a different host by editing a profile's `host` while leaving the
ciphertext alone.

Alumnus hashes the documents as Alumnus serializes them, not the bytes in the file. Each document is
written in the field order of the Rust definition, with `kind` first. Fields the definition skips
when empty or default are left out. There is no extra whitespace.

A file that has been reformatted, re-indented or had its keys reordered still opens, because the
documents parse back to the same values. Changing any value does not. Another program that writes
backups with secrets must reproduce this canonical form exactly.

### Secrets payload

```json
{
  "keys": [
    {
      "id": "5d2a…",
      "label": "deploy key",
      "secret": "-----BEGIN OPENSSH PRIVATE KEY-----\n…",
      "passphrase": "…"
    }
  ],
  "credentials": [
    { "profile": "0b9e…", "host_fingerprint": "SHA256:…", "password": "…" },
    { "profile": "71c4…", "key": "5d2a…" }
  ]
}
```

- **`keys[]`** are SSH keys from the exporting device's Keychain:
  - `id` is the key's Keychain id. It exists only so that credentials can refer to the key.
  - `label` is the key's name.
  - `secret` is the private key text as the Keychain stores it.
  - `passphrase` is the key's own passphrase. It is left out when the key has none.

  Only keys that an exported host uses are included. Keys held in Windows Hello or Touch ID cannot
  be exported, so they are counted as unreadable and left out.
  If an encrypted PKCS#8 key has no saved passphrase, the export reports it. During restore,
  the user can enter the key's passphrase for this import or skip that key. Alumnus does not
  save a passphrase supplied at this step.
- **`credentials[]`** give the saved sign-in of one exported host:
  - `profile` is the `id` of a `profile` document in this backup.
  - `username` is the SSH login override from the device or an Identity, when present.
  - `host_fingerprint` is the SSH host key fingerprint pinned to these credentials, when present.
    Version 2 adds this optional field inside the encrypted payload.
  - `password` is the host's saved password. It is left out when there is none.
  - `key` is the `id` of an entry in `keys` that the host signs in with. It is left out when
    there is none.

  A credential contains a username, password, or key. If a key cannot be exported, any username
  or password is still included.

The export resolves linked and inherited Identities for each host. It excludes passwords
remembered only at the SSH sign-in prompt and secrets stored in the Team Vault's shared
credential service.

## Import

Reading a backup goes through these steps, in order:

1. **Read.** The file must be a regular file of at most 16 MiB. Alumnus checks `format` and
   `version`, then parses the whole document strictly.
2. **Unlock.** If `secrets` is not `null`, the user either enters the passphrase or chooses "Import
   without passwords and keys". Both the key derivation and the decryption run off the UI thread.
3. **Filter.** Alumnus skips `credential` and `encrypted` documents and any document that fails the
   sync protocol's validation, and counts them as skipped. If two documents share an `id`, the
   whole file is rejected as malformed.
4. **Re-identify.** Every document gets a new random UUID, and every reference listed under
   [Documents](#documents) is rewritten to the new id. A reference to an id the backup does not
   contain is removed. Credentials follow their profile's new id. Because of this step, importing a
   backup into the library it came from never collides with the records that are already there.
5. **Order.** Groups are placed after their parents and snippet packages before their snippets. A
   group whose parent chain is cyclic moves to the top level. An import may carry at most 1,024
   records, the size limit of a vault.
6. **Review and apply.** From here the backup goes through the same review as every other import.
   The user picks a destination library and chooses either Add or "Update duplicates in place", and
   is warned about duplicates:
   - Hosts match on address, effective SSH port, and login name. Matching includes linked and
     inherited Identities as well as Team Vault usernames saved on the device.
   - Groups match on their path of names from the top level.
   - Packages match by name. Named snippets match by name within the selected destination
     package ID or among other unpackaged snippets. Unnamed snippets are always added.
   - Forwarding rules never match, so they are always added.

   In replace mode, a snippet's execution targets are replaced along with its script and inputs.
   Each target points to the matching destination host or the newly imported host. An empty
   target list clears all previous targets.
   An updated host keeps its current group when the imported host has none. Without replacement
   credentials, a host in the same group retains its inherited login.
   If reusing a group would change the imported host's effective port, the import sets the port
   explicitly on the host.
   Returning to the review keeps the selected library. If it becomes unavailable, the user
   must select a writable library before continuing.
7. **Secrets.** Backups include proxy settings but omit proxy logins, even in encrypted exports.
   Export results and import previews report the number of affected host and group settings.
   Re-enter these logins before using the restored proxies.
   Keys are added to the destination device's Keychain under new ids. A key that is
   already there is reused. Each credential is then saved for its host in the destination library,
   pointing at the new key id. Imported login names are saved on the device for Team Vault hosts.
   Passwords without a login name are skipped. In replace mode, hosts linked to an Identity
   keep that link and skip the incoming profile credentials. Restoring explicit credentials
   clears the preference for a destination group's Identity. A restored credential retains
   its original host key pin even when the destination trusts a different key. If merging
   credentials would change an existing pin, Alumnus skips that credential and reports it.

## Generated passphrases

The Export section can generate a passphrase. It has 30 characters drawn from
`abcdefghijkmnpqrstuvwxyz23456789`, an alphabet of 32 symbols that leaves out the look-alikes `l`,
`o`, `0` and `1`. The characters are written in groups of five separated by `-`, for example
`aju5e-py9it-4dnx8-hs3cm-w7gr2-bkv6f`.

Each character comes from one random byte taken modulo 32. Because 256 is a multiple of 32, the
choice is uniform. Each character carries 5 bits, so the passphrase carries 150 bits.

The format does not require generated passphrases. Any passphrase works.

## Compatibility

- Current writers use version 2 for encrypted backups and version 1 for files without secrets.
  Current readers accept both versions. A version 1 encrypted backup has no original host key
  pins to restore. A version 1 reader cannot open version 2 files.
- A reader must reject any `version` it does not implement and must not guess.
- A writer must not add fields to version 1. Readers reject unknown fields, so new fields require a
  new version.
- Document shapes follow `alumnus_sync_protocol`, so a protocol change can change the file format
  without anyone touching the backup code. Documents also reject unknown fields. When a newer
  Alumnus writes a field that an older one does not know, the older one refuses the whole file. A
  new required field also breaks reading older backups. Raise the backup `version` for either
  change, or make the new field optional and leave it out of the file when it holds its default.
