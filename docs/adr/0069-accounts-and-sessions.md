# 0069. Accounts and sessions: two tokens, and one that is used once

- Status: Accepted
- Date: 2026-12-22

## Context

The store (ADR 0067) acts for users, but nothing says yet who someone is. The threat model asks for access tokens that hold for 15 minutes, refresh tokens that are used once and whose reuse is noticed, hashes instead of tokens in the database, passwords hashed with Argon2id (ADR 0068), and a limit on how many passwords are checked at once.

## Decision

`duydas_server::account` has the functions for the tables, and `duydas_server::password` the threads for passwords. The requests that use them come with the part of the server for HTTPS.

### Names and passwords

- **A user name has 2 to 32 characters** from `a` to `z`, `0` to `9`, `.`, `_` and `-`, and begins and ends with a letter or digit. Capital letters are refused, not made small. With all of Unicode, far more names would look like another one; `l` and `1` still do. A name to show, with any characters, can come later beside it.
- **A password has at least 15 characters and at most 1024 bytes**, and every character is allowed. 15 is what NIST SP 800-63B-4 asks for if nothing else is needed to sign in. It also forbids rules such as "one digit, one capital letter".
- **A device's name has 1 to 64 characters**, none of them a control character. It is what the user will know a session by.

The rules are in `duydas-core`, so that the client can say the same before it asks the server. The server's functions take no name that breaks them, and only a password that was checked can be hashed: `Chosen` is a type of its own. So is `Stored`, for what comes out, so that a typed password is not stored by mistake.

### Checking passwords

A check took about 30 ms on the development computer (ADR 0068), and takes 19 MiB with 2 passes, OWASP's minimum for Argon2id. So it happens on threads of its own, neither in the event loop nor while a connection to the database is held. There are as many checks at once as threads, and a queue with a limit. If it is full, the answer is "busy" at once.

- **If there is no such user**, the password is checked against the hash of a random one that nobody knows. The answer is the same, after about the same time.
- **If a password was stored at another cost than today's**, it is hashed anew when the right one is there, and stored with the sign-in.
- **Between the check and the new session, what is stored may have changed.** So the session begins only if it is still what was checked. If not, the caller reads it and checks again. A sign-in and a change of the password lock the user's row, one at a time, so that no session slips through, and nobody keeps the change out by signing in all the time.
- **A new password ends all sessions of the user**, and begins one for the device it was changed on. If that one went on with its old tokens, so would whoever had stolen them.
- **A user has at most 100 sessions.** One more ends the one that was not refreshed for longest, and those that ran out.

### Tokens

A token is a prefix, `duydas_a_` or `duydas_r_`, and then in hexadecimal digits the session's number (16 random bytes) and a secret (32 bytes). The prefix says what the token is for, so that one is not taken for the other, and programs that look for leaked secrets can find it. The database has the SHA-256 of the secret. That is enough for something that cannot be guessed, and fast enough for every request.

| | Holds for | Goes |
|---|---|---|
| Access token | 15 minutes | With every request |
| Refresh token | 30 days | Only to get the next two |

**A refresh token is used once.** Refreshing gives two new tokens, and the ones from before do not hold any more. If an old refresh token comes back, two have it, and nobody can tell which of them is the thief. So the session ends (RFC 9700, section 4.14.2). No list of old tokens is needed: a secret that does not fit the session is an old one, or made up by someone who had a token. Outside the database the session's number is only in its tokens. Whoever can read the database could end sessions with it, but not use them. So the token is not signed, although the RFC asks for that when a token names its session.

**But the answer may get lost, or the request may only be slow.** Then an honest client asks again with the old token, and would be signed out for a bad connection. So each refresh has an attempt, a random number of 16 bytes that the client chooses. The new secrets are made from the old one and the attempt, with HMAC-SHA-256. The same request, repeated, therefore gives the same tokens, also when both arrive at once, and also when the first one comes late and its answer is in use already. That goes on until the client refreshes with the new token. They do not hold longer for it, so the access token may have run out when the client comes back late.

- **Someone who stole only the token** does not know the attempt. They cannot tell the new tokens, and end the session if they use the old one.
- **The client saves the attempt before it asks**, beside the token in the operating system's store for secrets (ADR 0008), and forgets it only when it has saved the new tokens. Then no crash in between costs the session.
- **The server does not add randomness of its own.** The first tokens are random and made by the server. If a client always chose the same number, someone who had one of its refresh tokens could work out those that follow. Duydaş's client has to choose it at random.

Another way was looked at: the old token holds until one of the new ones is used. A request that comes late still ends the session then, and a thief can use the old token while the client is away.

## Limits

- **A session that is used never ends by itself.** Each refresh gives it another 30 days. NIST SP 800-63B-4 asks for an overall limit, about 30 days at its lowest level, after which the user signs in again. Duydaş does without, so that people stay signed in on their own devices.
- **Someone who stole the token and the attempt** gets the same tokens as the client, until one of them refreshes again. So the theft shows one refresh later than it would without the attempt. After the client has saved the new tokens, there is no attempt to steal until it refreshes again.
- **A thief who has a refresh token of a client that does not come back** can go on with it. The user has to end the session, by its device in a list that is still to come, or with a new password.
- **If the answer to a change of the password gets lost**, the device is signed out like the others, and the user does not know whether the password was changed. The client should offer to sign in with the new one.
- **Requests that are under way with the old access token are refused** when a refresh is done. The client repeats them with the new one.
- **Nothing limits how often someone tries** for one name or from one address, beyond the queue. That belongs to the part for HTTPS. Until then, someone can keep the queue full.
- **After a change of the cost, the time can tell whether a name exists**, until that user has signed in once: their password is still checked at the old cost, and that of nobody at the new one.
- **A stored password may ask for up to 256 MiB and 10 passes**, so that the cost can be raised and lowered. What asks for more is an error. 19 MiB for each thread is therefore only the limit as long as all are stored at today's cost.
- **Commonly used passwords are not refused**, although NIST requires a list of them. The length keeps out the most common ones, but not all.
- **Letters that can be written in two ways are not made one.** A password with `ş` as one character does not fit if another keyboard sends `s` and a cedilla. NIST recommends NFC here, which `duydas-text` does not offer yet.
- **Sessions that ran out stay in the table** until their token comes, the user signs in or the password is changed. For users who do not come back, something has to clear them away from time to time.
- **Live connections do not end by themselves.** The functions that end sessions say which, and the gateway has to close the connections. If the connection to the database breaks during the commit, nobody knows whether they ended. The caller then tells the gateway that something may have changed, and it looks (ADR 0070). A connection ends in any case when its access token runs out.
- **Who may make an account is not decided here.** Invitations come in Phase 2.

## How it was tested

- 17 tests against PostgreSQL 15 and 19, in the same CI step as those of the store. Among them: a sign-in and a change of the password at the same time, in both orders; eight connections that sign in without a pause while the password is changed; six that refresh with the same token at once; a lost answer, and a request that comes late; and tokens that ran out.
- Without a database, 1 test of how tokens are read, 7 of the threads for passwords and 3 of the rules.
- 42 defects were put into the code on purpose, one at a time, and the tests found all of them. Two earlier rounds showed which tests were missing: a sign-in that overtakes a change of the password, an old token that waited while the session went on, no thread at all, and a stored password that asks for more than today's cost.

## Consequences

- The part for HTTPS can sign users in and out, and the gateway can ask whose an access token is.
- The request for a refresh has to carry the attempt.
- `store::create_user`, which made users without a name, is gone.
