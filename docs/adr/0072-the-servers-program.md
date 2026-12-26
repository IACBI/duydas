# 0072. The server's program: settings by name, one server for a database, and commands beside it

- Status: Accepted
- Date: 2026-12-24

## Context

All parts of the server are there (ADR 0067 to 0071), but nothing starts them. The program needs settings, and ways to stop, to renew its certificate and to make the first user. Three of its parts also left something for it to do:

- The gateway hears of a member who leaves only if someone tells it, or after 15 minutes (ADR 0070). A command that the operator runs is another process.
- Two servers on one database would miss each other's events (ADR 0070).
- If a proxy does not say where requests come from, all clients share the limits of one address, and nobody notices (ADR 0071).

## Decision

### Settings

- **Each setting is a name that begins with `DUYDAS_`**, in the environment or as a `NAME=value` line in a file that `--settings` names. The environment comes first. That fits containers and systemd as well as someone who runs a command by hand. The names are listed in [the guide](../self-hosting.md).
- **Mistakes keep the server from starting.** An unknown name in the file is an error. In the environment it is only told, as Kubernetes, for example, puts names there that begin with a service's own.
- **The safe choice is the default, and what is unsafe has to be said:**
  - It listens on `127.0.0.1`. For an address that others can reach, it wants a certificate, or `DUYDAS_BEHIND_PROXY=yes`.
  - Nobody may sign up without an invite (ADR 0085).
  - A database on another machine is reached with TLS unless `DUYDAS_DATABASE_TLS=no`.
  - A database over TCP needs a password.
- **It listens once the tables are ready**, as clients would otherwise wait for an answer all that time. Whether it can listen is tried before the tables are changed, as the older version could not go on with them.
- **The database's password can be in a file of its own**, as Docker's and systemd's secrets are. No message shows it, nor the line of a file that has a mistake.

### One server for a database

**The server has a connection of its own on which it holds an advisory lock** for as long as it runs. A second one waits 30 seconds for it, in case the first is just gone, and then gives up. The server asks the database something every second on that connection, and the database ends it after 20 seconds of silence. While the tables are changed it may be silent, and the systems check the connection instead (TCP keepalive). Otherwise a server whose machine or network failed would keep the lock for as long as the database's system keeps the connection, which is hours by default. The lock comes before the tables are changed, so a new version cannot change them under an old one that is still running.

If that connection breaks, the lock is gone too. The server connects anew and takes it again. If it cannot, it says so and goes on, as its own old connection may still be there. After 30 seconds that cannot be the reason any more: another server took over, and this one stops. Only what the database has just answered counts, so one that cannot be reached does not stop the server. A server that gets the lock back looks again at what everyone who is connected may read, as another one may have taken notes away meanwhile.

### Open files

**The server raises its own limit on open files** to what it needs for 16,384 clients, as far as the system lets it without special rights. Each client is one open file, and systemd, for example, begins a program with room for 1,024 and lets it have up to 524,288. Without that, a server was full at about 1,000 clients, and nothing in the guide said so.

**A part of them is not for clients:** as many as the pool has connections and the server has addresses, and 64 more. If clients could take all, a server whose connections to the database broke could not make new ones. If less than 16,384 is left, the server says at the start how many clients it takes. Any more wait until others leave.

### Commands

`user add`, `user password`, `user list`, `channel add`, `channel list`, `channel members`, `channel join` and `channel leave` **work on the database directly**, with the server's settings. So whoever has the database's password may use them, and nobody else. There is no network port for operators, and no user with special rights yet. (Since 2026-12-26 there are also `invite add`, `invite list` and `invite remove`, see [ADR 0085](0085-invites.md), and the commands `role …`, see [ADR 0086](0086-roles.md).)

**Changes leave a note in the table `changed_users`, in the same transaction.** The server looks there every second, tells the gateway, and then takes the note away. The note has a count, so that one which changed again meanwhile stays. A server without the lock leaves the notes for the one that has it. A command that ran while no server was there leaves its note for the next one, which does no harm.

**Commands do not change the tables.** They refuse if the tables are not up to date, and the server has to be started first.

**Passwords are typed twice and not shown, or are one line from the standard input.** They are no argument, as others on the machine can see those.

### Stopping and renewing

- **`SIGTERM`, `SIGINT` and the console's events on Windows** make the server stop: clients are told that it is going away, requests that are being done are answered, and what is being written is finished. One that still waits for the lock ends at once, but not one that is changing the tables. A second one ends it at once, also as the first process of a container, where a signal's own action does nothing. All threads block the signals and one waits for them, so nothing runs in a signal handler.
- **The certificate's files are read every minute.** If they changed, new connections get the new certificate, and those that are open stay. If the two files do not fit together, for example because only one was replaced yet, the server keeps the old one and tries again.
- **Sessions that ran out are deleted every hour.** Nobody can use them, but those of users who never come back stayed in the table (ADR 0069).

### What it says

The log is the standard error, one line for each thing, without the time, which systemd and Docker add. It tells the operator if the proxy does not say where requests come from, and also if requests from the same machine say that they came through a proxy which the settings do not name. It has no names of users, addresses or messages. What happens again and again is said once an hour, and what goes wrong for a while when it begins, when it changes, and when it is over.

## Limits

- **No sign of life for others.** There is no address that a proxy or an orchestrator can ask whether the server is well, and there are no figures.
- **No command deletes a user or a channel, or renames one.** That needs a decision on what becomes of the messages.
- **Two servers can run together for about half a minute**, if the first one's connection broke and the second took the lock meanwhile. Until the first stops, it may not pass on messages that were written through the other, and what commands change may reach only one of them.
- **If the database has no room for the lock's connection**, because the second server took the last places, the first does not learn that it was replaced, and both go on. It says all the time that it cannot look for changes. `max_connections` has to have room to spare.
- **The password's characters are hidden, but Ctrl+C while typing leaves the terminal so.** Usual shells set it back.
- **The files with secrets are read whoever may read them.** The program does not look at their permissions.
- **How many threads check passwords is not a setting**: half as many as there are processors, and at most 4.

## Alternatives

- **A configuration format such as TOML.** It would need a parser of our own for 14 settings, and containers would need a file.
- **`LISTEN` and `NOTIFY` for the notes.** They come at once, but are lost while the server is not connected. It would have to look at a table after connecting anyway, and one small query a second costs less than another way for the client to be spoken to.
- **An address for operators on the running server.** It needs its own permissions and tokens before the first user exists. Roles come in Phase 2, and the app will do most of this then.
- **`SIGHUP` to renew the certificate.** Windows has none, and whoever forgets to send it finds out when the certificate has run out.
- **Making a random first password and printing it.** It would stay in the terminal's history and in logs.

## How it was tested

- **The program itself, against PostgreSQL 15 and 19:** the tests start it as an operator does. They make users and channels while it serves, take someone out who is connected, set a new password, break its connections to the database, start a second server, and take the lock from a running one. On Linux they also freeze a server, whose lock the next one then gets, and stop servers that run and that are still starting.
- **Stopping** has a test that is a program of its own, as the signals have to be blocked before the first thread. A second request also ends one whose first is still being worked on. As the first process of a container it was tried by hand, with Docker.
- **nginx** with the configuration in the guide, tried by hand: signing in, the list of channels and the gateway's WebSocket went through with `curl`, and the server took the client's address from the proxy.
- **Tried by hand on Linux:** a password that is typed in a terminal does not show, and two that differ are refused; the server also serves with a database over a Unix socket. On Windows, it took a database over TLS, and refused one whose certificate nobody vouches for.
- **30 defects put into the code on purpose.** The tests found 29. The last one, a server that starts without the lock, was hidden as such a server now stops by itself later. The test was made stricter, and finds it now.
- **Two independent reviews** of the code and the documents. What they found is corrected: among other things, the lock stayed for hours after a failure of the server's machine, a server that had lost it took the notes away from the one that had it, a second signal did nothing in a container, and a proxy that the settings do not name went unnoticed. A second look at the corrections found that a network which fails twice in a short time could make a server stop that was the only one. That, too, is corrected, but has no test of its own.

Not tried: typing a password on macOS and in a Windows console, systemd with the unit in the guide, and Certbot with its script.
