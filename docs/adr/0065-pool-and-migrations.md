# 0065. A pool of threads for the database, and tables that change with the program

- Status: Accepted
- Date: 2026-12-22

## Context

A connection to PostgreSQL blocks its thread (ADR 0064), and the server's event loop may not wait (ADR 0058). So something has to stand between them: a few threads with a connection each, and a queue. sqlx would have brought a pool, and changes to the tables with each version as well (ADR 0005).

## Decision

Both are part of `duydas-postgres`.

### The pool

**A job is a closure that gets a connection.** `Pool::run` puts it in a queue and returns at once, so the event loop can call it. A thread that is free takes the oldest job, and the job sends its answer through the loop's `Handle`. There are 16 connections by default, a thread for each.

**A job is called exactly once**, with a connection or with why there is none, unless `run` itself refuses it. In both cases nothing was asked of the database, so whoever waits can be told, and can try again. The reasons are few:

| | When |
|---|---|
| `Full` | 1,024 jobs wait already |
| `Late` | its turn came after more than 10 s |
| `Down` | the database cannot be reached |
| `Closed` | the server stops |

The queue has a limit because the loop's does not: whatever waits for the database is memory, and an answer that comes too late helps nobody. The limits are options.

**Lost connections come back by themselves.** Each thread connects again as soon as it has lost its connection, so a database that restarts is not noticed by jobs that wait meanwhile, if it is quick. If connecting fails, the thread rests, for 100 ms first and up to 5 s later, but no longer than until another one succeeds. The database counts as down once every thread has tried and none has a connection. From then on jobs are refused at once instead of waiting in vain. A single failure is not enough, as the next thread may be about to succeed.

**A job gets a connection that works, as far as that can be known without asking.** Before each job, the thread looks whether the database has closed the connection, and if it has, another connection does the job. One that nobody used for 30 s is asked something small, so that a loss without a word is found by that and not by a job, which would wait for 40 s.

**A job cannot spoil the connection for the next one** by leaving a transaction open, by panicking or by breaking the connection: it is replaced then. In the release build a panic ends the program, as everywhere. What a job sets for the session stays, so jobs should not do that.

**What is wrong is told once.** The program passes a function that is called when a connection cannot be made, when the reason changes, and when it works again. It is for the log.

**Stopping** refuses what waits, and waits for what runs. That can take as long as a statement may, and a few seconds more if a thread is connecting.

### Changes to the tables

**The program carries its tables with it**, as a list of statements. The first entry makes version 1 out of an empty database, the next one version 2, and so on. `migrate` brings a database to the last version, before the server accepts anyone.

- **Each change is a transaction, together with the note that it was made**, in the table `duydas_migrations`. So it is there or it is not, also if the power fails.
- **Only one program at a time changes the tables.** An advisory lock sees to that, for several servers that start at once. The others wait, and then find that nothing is left to do.
- **A change that was made stays as it is.** The note has the SHA-256 of its statements. If the program has others for the same version, someone changed history, and the server does not start, as nobody knows what the tables look like.
- **A database that is newer than the program is refused.** An older server could write things that the new tables do not expect.
- **There is no way back.** Statements that undo a change are rarely tested, and cannot bring back what was deleted. Going back to an older version means restoring a backup from before.

The position in the list is the version, and there are no numbers to give. Two branches that both add a change then meet in a merge conflict, or at least in one order, and not in the same number twice.

## Limits

- **`Late` is only told when a job's turn comes.** If every connection waits for a slow statement, the jobs behind them wait as well, up to the statements' own limits. Whoever asked has to have a limit of their own.
- **Jobs begin in order, but run side by side.** Two messages of the same person can overtake each other if both are given at once. The server has to wait for one before it gives the next.
- **There is one queue.** A flood of slow searches can hold up messages. Two pools can keep them apart, if a measurement asks for it.
- **A change that takes long keeps the server from starting**, and locks its tables as long. It needs a connection with more time for its statements. What PostgreSQL does not do in a transaction, such as `CREATE INDEX CONCURRENTLY`, is not possible.
- **The user of the database has to be allowed to change its tables.** The server uses the same one for everything else, for now.
- **Someone who can write to the database can write the notes too.** The checksum finds mistakes, not attacks.

## Alternatives

- **Hand out connections**, as most pools do, and let each caller give theirs back. The event loop cannot wait for one, and the threads would still be needed.
- **A thread for each request.** A hundred requests at once would be a hundred threads for 16 connections.
- **A connection only when it is needed.** That saves processes on the database's side when little happens, but the first message after a pause would wait for a handshake and for the proof of the password.
- **Files with numbers or dates in their names**, read when the server starts, as many tools do. They can go missing or be from another version. The program and its tables belong together.

## Verification

- **Tests against a database that a thread plays:** the order of jobs, each reason to be refused, a database that is down, comes back, lets in fewer connections than asked for, or closes each at once, connections lost between jobs and spoiled by them, and stopping at each of these moments.
- **Tests against PostgreSQL 15.20 and 19.0:** 200 jobs while the database ends all connections four times, where each job is answered and the count in the table fits to the answers; changes that fail, that were altered, that are missing or from a newer version; six programs that start at once; and a lock that someone else keeps.
- MUTATIONS
- The first run against a real database found a mistake in the pool: one failed try to connect was enough to refuse every job, while the other threads were about to succeed.

SPEED

Not tried: a database on another machine, a restart of a large one, and days of running.

## Consequences

- The server can use the database without waiting for it. Its jobs should be short, with one transaction each.
- Each release that changes the tables adds to the list, and a test runs the whole list on an empty database.
- Next: the server itself, with its first tables.
