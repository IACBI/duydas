# 0083. After a backup is restored: the logs get another name

- Status: Accepted
- Date: 2026-12-26

## Context

Each channel has a log, and a client remembers up to which number it has it. The server goes on from there (ADR 0066). If the operator restores a backup, the last entries are gone, and new ones get their numbers. A client that was ahead of the log got the whole channel anew. But once the log had grown past it again, neither side noticed that the client's last messages were others than the server's. It went on showing what was not there any more, and never got what was there in its place.

## Decision

**The logs have a name**, 16 random bytes, one for all channels of a database. The server says it in `Ready`. A client keeps it with its positions, and sends both in `Hello`. If the name is not that of the server's logs, the positions mean nothing, and each channel begins anew with `Resync`. A client that hears another name than the one it has drops all timelines and positions at once, in one record on the disk, so that no crash can leave old positions with the new name. What is still to be sent stays, and so do the channels' names.

**The server finds out by itself that a backup was restored.** With the name it keeps where the database was when it got it: the cluster's identifier, its timeline, and the numbers of the database and of the table. A dump that is restored makes the table anew, a copy of a database is another database, and a recovery to a point in time begins another timeline. When the server starts and is somewhere else than the name says, it makes a new one. If it was wrong about that, such as after `pg_upgrade`, clients load the channels once more and nothing is lost.

**A server that is running looks too, each second.** It connects again by itself after the database was away, and would otherwise go on with the old name. It stops with an error if the logs are not those any more that it told its clients of. The service starts it again, and then it gives the new name. Within that second a client can get wrong messages, which it drops with the rest when it hears the new name.

**`duydas-server restored` is for what cannot be told.** If the files of the whole database were put back as they were, such as from a snapshot of the machine or a plain `pg_basebackup`, all of that is as it was. Then the operator says it. The command wants the server to be stopped, as that has told its clients the old name. It also brings the tables up to date, unlike the other commands, so that no server has to run with the old name before.

## What else a restored backup means

- Messages from after the backup are gone, also from the devices of those who had them, once they connect.
- Someone who used the app since then has a token that the backup does not know. They have to sign in again, and messages that were not sent yet are deleted with the session (ADR 0077). Tokens hold for 15 minutes, so that is most of those who used it. The name is for the others: whoever got messages after the backup, but did not renew their token since.
- Passwords, members and sessions are those of the backup. A password that was changed because someone knew it is the old one again, and a session that was ended may be open again. The operator has to do such changes once more.

## Not covered

- Numbers of channels are given again too. A message that waits for a channel made after the backup could go to another one that has its number by then, if the user is in that one.
- A dump of the rows only, put into tables that are there, keeps the old name. `restored` is for that too.

## Alternatives considered

- **Only the command.** An operator who restores a backup has other things in mind, and forgetting it would show nowhere.
- **A new name at each start.** All clients would load everything after each restart.
- **A name for each channel.** It would be sent and kept for each, and a restored backup is one of all channels.
- **A hash over the log's entries.** It would find any difference, but the server would have to keep one for each entry.

## Testing

- With PostgreSQL 15 and 19, the real server and `pg_dump` and `pg_restore`: a backup is made, a message written that is lost later, the backup restored, and more written, until the log is longer than before. A client with the old position gets the channel anew, and one with the new name and the same position goes on. Then the same with the command, with a backup that is restored under a running server, and with tables from before an upgrade.
- A copy of a database gets another name, and `VACUUM FULL`, which moves a table, changes nothing.
- The client, its cache, also after it is closed and opened, and the app, against servers in the tests whose logs change.
- The ways to restore that change the place were tried by hand on both versions: into a new database, into the old one with `--clean`, and as a copy. An independent review tried a recovery to a point in time on version 19: the timeline changes, and the name with it. Not tried: `pg_upgrade`, logical replication, and databases that a provider runs.
