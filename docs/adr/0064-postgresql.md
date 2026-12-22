# 0064. A PostgreSQL client of our own: blocking, strict and small

- Status: Accepted
- Date: 2026-12-22

## Context

The server will keep its data in PostgreSQL (ADR 0005), and was to reach it with sqlx. ADR 0021 rules that out, so the client is ours to write. The database itself stays: nobody would want to trust a new one with their messages, and hosts know how to back up and restore this one.

Most of what sqlx does is not needed: other databases, an async runtime, rows that become structures by themselves, and every type there is.

## Decision

A crate of its own, `duydas-postgres`, on `duydas-net` for TLS and `duydas-sys` for cryptography. It speaks PostgreSQL's protocol 3.0, which every version since 7.4 understands, and it is tried with every change on the oldest and the newest version that PostgreSQL supports.

### Connections

**They block.** A connection belongs to a thread, and that thread waits. The server's event loop may not wait (ADR 0058), so the database gets threads of its own, and hands the results over. The number of connections is small, as each is a process on the other side. How the threads share the work is in ADR 0065.

**TLS is on or off, and nothing in between.** If it is on and the database has none, that is an error. libpq's default, to try TLS and go on without it, protects from nobody who can change what is on the way. After the database's one byte that says yes, everything that follows is the handshake's, so bytes that someone puts behind it cannot pass for the database's (CVE-2021-23222). As for everything else over TCP it is TLS 1.3 (ADR 0061), which PostgreSQL has if it was built with OpenSSL 1.1.1 or later. A TLS configuration names its protocol in the handshake, and the names were always HTTP's until now. PostgreSQL refuses that name since version 17, and did not look at it before. So there is a configuration for PostgreSQL, and any other is refused before a byte is sent.

**The password is proven, not sent.** Only SCRAM-SHA-256 is there, which has been PostgreSQL's default since version 14. A database that asks for the password itself or for an MD5 of it gets nothing. The database has to prove that it knows the password as well, and if a password is set and it does not ask for it, that is an error too: whoever answers in its place would do just that. Its number of iterations has to be from 4096 to 1,000,000. With fewer, someone in the database's place could get something from which a password can be guessed cheaply. With these it takes longer, but a weak password can still be guessed, so it should be long and random. More would keep this end busy for long, each time anew, for whoever asks. If no password is set, a database that asks for none is accepted, as with `peer` on a Unix socket. It has proven nothing then.

**Each connection sets what it depends on**: UTF-8, UTC, the schema `public` for names without one (ADR 0065), and how long a statement (30 s), a wait for a lock (10 s) and a pause within a transaction (60 s) may take. The database keeps to these times itself. If it does not answer 10 s after a statement's time either, this end closes the connection. Several statements at once, as for changes to the tables, have this time each. PostgreSQL holds their answers back until the last one is done, so this end waits for as long as all of them may take together. A database whose own encoding is not UTF-8 is refused, as it could not store everything people write.

### Statements

**A statement is a `&'static str`**, so it is part of the program. Values go apart from it, as parameters. A statement that is put together at run time, with something in it that a person wrote, does not compile, unless the program leaks the string on purpose. It also limits how many prepared statements a connection can have, so that no cache needs to drop any. The price is that a search with optional filters needs either SQL that allows for that or several statements.

**Each is prepared once per connection.** The first use asks the database for the types of its values and columns. Then a value that does not fit is an error here, before the statement runs, and a number is written as wide as its column is. If a table has changed since, a value that does not fit the old type is tried once more with the new one. If the database itself finds that the statement fits no longer, it fails once and is prepared again with the next use. If that happens within a transaction, the transaction has to begin again.

**The types** are what the server's tables will need: `boolean`, `smallint`, `integer`, `bigint`, `double precision`, `text` and `varchar`, `bytea`, `uuid`, `timestamptz`, and `bigint[]` for `= ANY($1)`. All go in PostgreSQL's binary format. A number is read as its own type or a wider one, and null only as an `Option`.

**A result is read whole**, up to 64 MiB of memory by default. More closes the connection, as the rest would have to be read otherwise.

### Transactions

`begin` gives a `Transaction`, which borrows the connection. If it is dropped, it is rolled back, so an early return with `?` leaves nothing behind. If it is forgotten instead (`mem::forget`), the next statement outside of it closes the connection.

- **`commit` looks at what the database did.** For a transaction in which a statement failed, PostgreSQL answers `COMMIT` with `ROLLBACK` and no error. Here that is `Error::RolledBack`.
- **If the connection fails during the commit, nobody knows** whether it went through. That error is not hidden, and nothing is repeated. For messages, the client's send id settles it (ADR 0005).
- **`Error::is_conflict`** tells when a transaction only met another one, so that its caller can do it again from the start.
- **A `BEGIN`, `COMMIT` or `ROLLBACK` by hand** closes the connection. After each statement the database says what it was, and after each command whether it is in a transaction. Both have to be what this end thinks. That includes `COMMIT AND CHAIN`, after which a rollback would undo less than its caller believes, and going back to a savepoint, as the database calls that a rollback too.

### Errors

An error either leaves the connection usable, as when the database refuses a statement, or closes it for good, the socket included, so that the database gives back an open transaction's locks at once. There is no third kind in which nobody knows what comes next. An answer that is there before anything was asked closes it as well, as it would be taken for the next statement's. What PostgreSQL calls the detail of an error often quotes the row. It can be asked for, but it is not in what is printed, so that the server's log does not collect it. The message itself is printed, and may quote a value where a statement converts text. PostgreSQL's own log has the detail as well, unless `log_error_verbosity` is `terse`.

## Limits

- **Each statement takes a round trip**, and its first use on a connection takes two. A transaction with three statements waits five times, with `BEGIN` and `COMMIT`, which is slow if the database is far away. Sending several at once would save that, and can come if a measurement asks for it.
- **No canceling from outside.** A statement ends by its own time. A server that shuts down may wait up to 40 s for the one that runs, and as long again for the rollback.
- **A connection that is lost without a word** is only noticed by the next statement, after 40 s. `check` sees only what the database has said.
- **A password has to be ASCII.** For others, the standard wants them normalized first (SASLprep), which needs tables that nothing else here has.
- **No channel binding** (`SCRAM-SHA-256-PLUS`). It would help if an authority gave someone else a certificate for the database's name. Whoever has that could pass everything on between the two ends, and read it.
- **No client certificates, Kerberos, `COPY`, cursors, or results in parts**, and nothing is done with `NOTIFY`.
- **An address that does not answer** takes its share of the time to connect: a name's addresses are tried one after the other, and the time is divided among them.
- **Some of connecting has no time limit from here**: looking up the name, connecting to a Unix socket, the proof of the password, and the system's judgment of a certificate (ADR 0062). The system's functions take none.

## Alternatives

- **A database of our own**, or SQLite. The first is far too much to trust soon. SQLite is third-party code, and has one writer at a time.
- **libpq through `duydas-sys`.** It is PostgreSQL's own client, but it is third-party code, and needs OpenSSL for TLS.
- **On the event loop**, without threads. Each request would then become a state machine that is called back between its statements. Threads that wait are simpler, and as many as there are connections is not many.
- **Text format for values.** Easier to read in a trace, but numbers and times would have to be parsed, and the settings for dates would matter.

## Verification

- **Tests against a database that a thread plays**, for what a real one does not do: letting a client in without its proof, a wrong proof, passwords asked for in the clear, bytes behind the answer to TLS, lengths and counts that are wrong, an answer nobody asked for, a commit without an answer, one byte every 20 ms.
- **Tests against PostgreSQL 15.20 and 19.0**, each over TCP, over TLS and on Linux over a Unix socket: values and their limits, errors, isolation, conflicts, times, a connection that the database ends, a table that changes, and eight connections that count up the same row, 400 times in all. CI runs them with every change.
- SCRAM and what it is made of are checked against the values in RFC 7677, RFC 7914, RFC 4231 and FIPS 180-2.
- Of 91 deliberate breakages, 87 fail a test, one of them only on Linux. The other four: one changes nothing, one hides that an alert could not be sent, one lifts the time limit for a database that never stops talking, which on the test machine paused by itself, and one takes a part of a message as all of it when the system accepts no more at once, which did not happen. Ten passed at first, and tests were added or made stricter for them.
- The tests found three mistakes in the client itself: the wrong name for its protocol in TLS, a goodbye to a database that had not let it in, and waiting for input after TLS had said that there would be none. An independent review found more. Among them: `COMMIT AND CHAIN` went unnoticed, a long change to the tables would have been cut off, a statement did not recover when a column got another type, and whoever answers in the database's place could take up time and memory beyond the limits.

**Speed.** The `postgres` example writes a message, its entry in the event log and the channel's new number in one transaction: five round trips and a commit that reaches the disk. The database was PostgreSQL 19 in Docker on the same machine, as it comes.

| | A second | p50 | p99 |
|---|---|---|---|
| Windows 11, 1 connection | 212–214 | 4.5–4.6 ms | 7–8 ms |
| Windows 11, 16 connections | 2,123–2,297 | 6.8–7.0 ms | 11 ms |
| Linux, 1 connection | 397–402 | 2.4 ms | 3 ms |
| Linux, 16 connections | 3,620–3,645 | 4.3 ms | 5 ms |

Two runs each on a computer that was otherwise nearly idle, with 4 s for each row, so few messages decide a p99. Each connection wrote to channels of its own; in one channel, writers wait for each other. On Windows the second run was with TLS, and a difference of less than about a tenth would not show; every message crossed into Docker's virtual machine. Linux is a container on the same machine, where the database had two processors and 4 GB. A page of 50 messages takes 0.1 to 0.2 ms on Linux and 0.5 to 0.7 ms on Windows (p50).

With other programs busy on half of the processors, the p99 of a message went up to 54 ms on Windows and 25 ms on Linux.

The server's budget of 50 ms (p99) for a message to 1,000 receivers begins with the commit, so most of this time comes before it.

Not tried: a database on another machine, hosted ones, days of running, and PgBouncer. By its documentation, PgBouncer refuses the time limits and the schema that this client sets when it connects, unless `ignore_startup_parameters` names them, and then nothing sets them.

## Consequences

- The server can use its database, with statements that are checked by the database and not by the compiler. A wrong statement is found by a test that runs it, so each needs one.
- Self-hosting needs PostgreSQL 15 or later, in UTF-8. If the database asks for a password, that has to be stored as SCRAM-SHA-256, and with TLS it needs TLS 1.3 and a certificate for its name.
- Threads that share the connections, and changes to the tables with each version, are in ADR 0065.
