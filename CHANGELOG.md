# Changelog

## Unreleased (source version 0.1.0)

- `cmlc`: read-only questions to a person's mail (`folders`, `search`, `questions`, `count`, `show`, `thread`), also over MCP, from a JMAP server or an inventory of old mail.
- `dedup`: finds duplicate messages and shadow mailboxes in JMAP accounts and tidies them (`check`, `apply --yes`).
- `cmlc questions` looks for replies in the threads of the messages found and in the mail to their senders, instead of all sent mail; an automatic answer is no reply.
- `cmlc`: rows carry thread, recipients, attachment names and the list; `--with` and several people; `search --awaiting-reply`; counts by recipient and year with unread, answered, list, first and last; one time form (`--before` includes its day, months and years by the calendar); paging for `folders` and `thread`; errors say what to do. The answers of `count` changed form.
