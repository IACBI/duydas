# 0065. A pool of threads for the database, and tables that change with the program

- Status: Accepted
- Date: 2026-12-22

## Context

A connection to PostgreSQL blocks its thread (ADR 0064), and the server's event loop may not wait (ADR 0058). So something has to stand between them: a few threads with a connection each, and a queue. sqlx would have brought a pool, and changes to the tables with each version as well (ADR 0005).

## Decision

Both are part of `duydas-postgres`.

### The pool

**A job is a closure that gets a connection.** `Pool::run` puts it in a queue and returns at once, so the event loop can call it. A thread that is free takes the oldest job, and the job sends its answer through the loop's `Handle`. There are 16 connections by default, a thread for each.

**A job is called exactly once**, with a connection or with why there is none, unless `run` itself refuses it. If it gets none, or is refused, nothing was asked of the database, and it can be tried again. A job whose connection breaks while it runs gets the error and is not repeated, as a commit may have gone through (ADR 0064). The reasons to get none are few:

| | When |
|---|---|
| `Full` | 1,024 jobs wait already |
| `Late` | its turn came after more than 10 s |
| `Down` | no connection can be made |
| `Closed` | the server stops |

The queue has a limit because the loop's does not: whatever waits for the database is memory, and an answer that comes too late helps nobody. The limits are options.

**Lost connections come back by themselves.** A thread finds out that its connection is lost with its next job, or after 30 s without one, and connects again at once. If that works, jobs notice nothing. A new connection is asked something small before it counts, as a database, or what stands before it, may let a client in and be of no use then. If that or connecting fails, the thread rests, for 100 ms first and up to 5 s later, but no longer than until the database is back. The database counts as down once no thread has a connection, and each has tried since it lost its own. Then the jobs that wait are refused, and new ones at once, instead of waiting in vain. That is also what happens while a database restarts. A single failure is not enough, as the next thread may be about to succeed.

**A job gets a connection that works, as far as that can be known without asking.** Before each job, the thread looks whether the database has closed the connection, and if it has, another connection does the job. One that nobody used for 30 s is asked something small as well, so that a loss without a word is usually found by that. A job that comes before it waits for 40 s.

**A job cannot spoil the connection for the next one** by leaving a transaction open, by panicking or by breaking the connection: it is replaced then. In the release build a panic ends the program, as everywhere. What a job sets for the session stays, so jobs should not do that.

**The same reason is not told twice in a row.** The program passes a function that is called when a connection cannot be made, when the reason changes, and when it works again. It is for the log. It has to return quickly, as threads that connect wait for it, and must not drop the pool.

**Stopping** refuses what waits, on the thread that drops the pool, and waits for each job that runs to come to its end. That can be up to 40 s for each of its statements, and as long again for a rollback. A thread that is connecting can take 10 s, and 40 s more if the database lets it in and does not answer then.

### Changes to the tables

**The program carries its tables with it**, as a list of statements. The first entry makes version 1 out of an empty database, the next one version 2, and so on. `migrate` brings a database to the last version, before the server accepts anyone.

- **Each change is a transaction, together with the note that it was made**, in the table `duydas_migrations`. So it is there or it is not, also if the power fails. A change with a `COMMIT` of its own escapes from that. It is an error, but the database has kept the change by then, without the note, and someone has to repair that by hand. A test that runs the list will find it before.
- **Only one program at a time changes the tables.** An advisory lock sees to that, for several servers that start at once. The others wait, and then find that nothing is left to do. They wait no longer than for any lock, which is 10 s by default, and fail then.
- **A change that was made stays as it is.** The note has the SHA-256 of its text, so even a comment or a space counts. Only its name may change. If the program has others for the same version, someone changed history, and the server does not start, as nobody knows what the tables look like.
- **Each change begins with the same settings.** What the one before set is reset, names without a schema are in `public`, and the notes are always there. PostgreSQL's own default looks into a schema with the user's name first, if there is one. A change that makes such a schema would have hidden the notes, and all changes would have been made a second time. So every connection of the client says `public` when it signs in.
- **A database that is newer than the program is refused.** An older server could write things that the new tables do not expect. This is looked at only when a server starts, so older ones have to be stopped before an upgrade.
- **There is no way back.** Statements that undo a change are rarely tested, and cannot bring back what was deleted. Going back to an older version means restoring a backup from before.

The position in the list is the version, and there are no numbers to give. Two branches that both add a change then meet in a merge conflict, or at least in one order, and not in the same number twice.

## Limits

- **`Late` is only told when a job's turn comes.** If every connection waits for a slow statement, the jobs behind them wait as well, up to the statements' own limits. Whoever asked has to have a limit of their own.
- **Jobs are taken in order, but run side by side.** Two messages of the same person can overtake each other if both are given at once. The server has to wait for one before it gives the next.
- **There is one queue.** A flood of slow searches can hold up messages. Two pools can keep them apart, if a measurement asks for it.
- **A change that takes long keeps the server from starting**, and locks its tables as long. It needs a connection with more time for its statements, and the servers that wait for it need more time for locks. What PostgreSQL does not do in a transaction, such as `CREATE INDEX CONCURRENTLY`, is not possible.
- **The user of the database has to be allowed to make tables in `public`.** Since PostgreSQL 15 that is only the database's owner by default. The server uses the same user for everything else, for now.
- **Someone who can write to the database can write the notes too.** The checksum finds mistakes, not attacks.

## Alternatives

- **Hand out connections**, as most pools do, and let each caller give theirs back. The event loop cannot wait for one, and the threads would still be needed.
- **A thread for each request.** A hundred requests at once would be a hundred threads for 16 connections.
- **A connection only when it is needed.** That saves processes on the database's side when little happens, but the first message after a pause would wait for a handshake and for the proof of the password.
- **Files with numbers or dates in their names**, read when the server starts, as many tools do. They can go missing or be from another version. The program and its tables belong together.

## Verification

- **Tests against a database that a thread plays:** the order of jobs, each reason to be refused, a database that is down, comes back, lets in fewer connections than asked for, or closes each at once, connections that are lost between jobs, spoiled by them, or of no use from the start, and stopping while jobs run, wait or are refused.
- **Tests against PostgreSQL 15.20 and 19.0:** 200 jobs while the database ends all connections four times, where each job is answered and the count in the table fits to the answers; changes that fail, that were altered, that are missing or from a newer version, or that set something for the next; six connections that make the same changes at once; and a lock that someone else keeps.
- **A restart of the real database**, once by hand, while a job was given about every 5 ms: jobs were refused for 0.85 s, and all others were done.
- Of 57 deliberate breakages, 56 fail a test. The other one leaves out what happens to a job that a thread gives back in the moment in which the pool closes. Of the first 46, 14 passed, and tests were added for all but that one.
- The first run against a real database found a mistake in the pool: one failed try to connect was enough to refuse every job, while the other threads were about to succeed. An independent review found more. Among them: the notes were looked for in whatever schema came first, a database that lets clients in and closes the connection never counted as down, threads could rest for 5 s although the database was back, and the longest possible time between two tries ended the threads. It also found that several statements at once had to be done within the time of one, which was a mistake in the client (ADR 0064).

**Speed.** The `postgres` example gives a pool of 16 connections the same work as in ADR 0064: a message, its entry in the event log and the channel's new number in one transaction. Several threads each wait for their answer before they ask again. The set-up is that of ADR 0064.

| | A second | p50 | p99 |
|---|---|---|---|
| Windows 11, 16 connections without a pool | 2,189–2,276 | 6.8 ms | 10–11 ms |
| Windows 11, 16 threads ask | 2,206–2,288 | 6.7–6.9 ms | 10 ms |
| Windows 11, 64 threads ask | 2,214–2,282 | 27–28 ms | 41–47 ms |
| Linux, 16 connections without a pool | 3,570–3,662 | 4.3–4.4 ms | 5 ms |
| Linux, 16 threads ask | 3,472–3,586 | 4.4 ms | 5–7 ms |
| Linux, 64 threads ask | 3,520–3,536 | 18 ms | 22–41 ms |

So the pool itself costs little next to a transaction. With 64 threads, each job waits for three others first, and the time is four times as long. Reading a page of 50 messages is much quicker, so the pool shows more: it takes 0.05 to 0.1 ms longer (p50), which is about 0.7 ms instead of 0.65 to 0.7 ms on Windows, and 0.24 to 0.31 ms instead of about 0.2 ms on Linux. The latter is from the slower runs below.

These are two runs on Windows, the second one with TLS, and three on Linux, with 4 s for each row, on a computer that was nearly idle when they began. Three runs before them, one on Windows and two on Linux, were slower with and without the pool. With 64 threads, they wrote 1,400 to 2,800 messages a second, with a p99 of 65, 122 and 460 ms. That did not happen again, and the cause is not known.

Not tried: a database on another machine, and days of running.

## Consequences

- The server can use the database without waiting for it. Its jobs should be short, with one transaction each.
- Each release that changes the tables adds to the list, and a test has to run the whole list on an empty database.
- Next: the server itself, with its first tables.
