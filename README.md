# cmlc

Mail checks, canaries and the command line (the `c` letter of the mail family). Today it holds one tool:

**`dedup`** finds duplicate messages and shadow mailboxes in JMAP accounts and tidies them.

    dedup check --all | --account NAME [--account NAME ...] [--settings FILE]
    dedup apply --all | --account NAME [--account NAME ...] [--settings FILE] --yes [--archive-role-only]

Exit codes: 0 success, 1 any account failed, 2 usage, unknown account or unusable settings, 3 `apply` without `--yes`.

**What belongs here and what in `cmlv`:** `cmlc` holds the checks and tools that work on our own mail from the inside (our accounts, mailboxes and server); a check of how the rest of the world sees our mail (acceptance at another provider, SPF, DKIM, DMARC) belongs in [`cmlv`](https://git.corbet.ch/corbet-mail/cmlv).

## What it looks at

- **Duplicate messages.** Two messages of one account with the same Message-ID, the same set of mailboxes and the same size are a candidate pair. The earlier one (by receive time, then by id) is kept. The later one is a duplicate only when the SHA-256 of both blobs is equal; that hash check alone decides for a message without a Message-ID.
- **Shadow mailboxes.** A top-level mailbox without a role that is called `Sent`, `Junk` or `Trash` while another mailbox already has that role (`sent`, `junk`, `trash`) shadows it. Its messages move to the real one and the empty shadow is destroyed.
- **The archive role.** A top-level `Archive` mailbox without a role gets the role `archive` when no mailbox has it. When another mailbox already has the role, `check` reports the plain `Archive` as a shadow and `apply` leaves it alone.

## Guarantees

- Metadata only: no subject or address fields are read. A full blob is downloaded only to hash it and is dropped.
- A verified duplicate is moved to the mailbox with role `trash`; it is never destroyed.
- Nothing is destroyed except an empty shadow mailbox, and its count is read again first.
- A message that also sits in another mailbox keeps that membership.
- `check` is read-only. `apply` without `--yes` prints the plan and changes nothing (exit 3).
- One account password is in memory at a time; none appears in an argument list or a log (the transport hands credentials to `curl` through its standard input).
- Idempotent: a second `apply --yes` finds nothing to do.

## Settings

The tool carries no account name, host name or path of its own. One TOML file declares what is private; `dedup.example.toml` shows the shape with invented values:

| Key | Meaning |
|---|---|
| `secrets_file` | A sops file with `jmap_url` (the server address) and `mailboxes.<account name>` (one password per account). A leading `~/` means the user's home directory. |
| `accounts` | The account names (JMAP user names) the tool may act on. `--all` means all of them; `--account NAME` must name one of them. A name is plain: letters, digits and `. _ @ + -`. |

The file is found in this order: `--settings FILE`, the `DEDUP_SETTINGS` environment variable, `$XDG_CONFIG_HOME/dedup/settings.toml`, `~/.config/dedup/settings.toml`. A missing or invalid file ends the run with exit 2 before any account is contacted.

Needs `curl` and `sops` on the path.

## Build, run, release

    cargo build --release --locked    # the binary is target/release/dedup
    cargo test --locked

Run `dedup check --all` first (read-only), then `dedup apply --all --yes`. There is no binary release yet: version 0.1.0 is the source. When a release is published it will follow the family's rule (a static binary and `SHA256SUMS` on the release page); a deployment then pins its version and checksum and compiles nothing. See [CHANGELOG.md](CHANGELOG.md).

## Licence

LGPL-3.0-only WITH LGPL-3.0-linking-exception. See `LICENSE`, `LICENSES/` and `REUSE.toml`.
