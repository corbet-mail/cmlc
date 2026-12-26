# Changelog

## Unreleased (source version 0.1.0)

- `cmlc`: read-only questions to a person's mail (`folders`, `search`, `questions`, `count`, `show`, `thread`), also over MCP, from a JMAP server or an inventory of old mail.
- `dedup`: finds duplicate messages and shadow mailboxes in JMAP accounts and tidies them (`check`, `apply --yes`).
- `cmlc questions` looks for replies in the threads of the messages found and in the mail to their senders, instead of all sent mail; an automatic answer is no reply.
