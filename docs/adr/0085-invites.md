# 0085. Invites: a code that makes an account, good for a few and for a while

- Status: Accepted
- Date: 2026-12-26

## Context

A server lets nobody sign up unless the operator opens it to everyone (ADR 0071). Otherwise the operator makes each account by hand, and with it a password that they then know. Phase 2 is about communities that are open only to those who were invited.

## Decision

**An invite is a code that whoever has it can make an account with.** It is good for 1 to 1,000 accounts and holds for 1 to 365 days, both of which have to be said. It can name channels, and the new users are in them at once. There is one kind of server, one community (ADR 0059), so an invite is for the server and not for one of several.

**The code is `duydas_i_` and 32 hexadecimal digits,** 128 random bits. The beginning says what it is, also to programs that look for secrets in the wrong places, as with tokens (ADR 0069). It is a code to type or to copy, not a link, as there is nothing yet that would open one. Spaces around it and capital letters do no harm.

**The database has only its SHA-256 hash.** Whoever sees the tables or a backup cannot use the invites in it. So the code is shown once, and an operator who lost it makes a new one. A slow hash would add nothing, as nobody can try out 128 bits.

**A use is taken in the same transaction that makes the account.** If the name is taken, or the server fails, the invite is as good as before. If several people want the last use, their transactions wait for each other, and one gets it.

**The server looks at the invite before it hashes the password,** which costs far more. It looks again when it makes the account. What does not even look like a code is refused without asking the database.

**Whoever has no invite learns nothing.** The answer is `INVITE_NOT_VALID` whether the code never was one, ran out, was used up or was taken back. On a server that is not open to everyone, that a name is taken is only told to those whose invite holds. Trying codes counts against the limit on new users for each address (ADR 0071), 10 at once and then one a minute.

**An invite has to hold even if everyone may sign up,** as someone who gives one wants its channels.

**The operator makes them, with commands** (ADR 0072): `invite add`, `invite list` and `invite remove`. The list has numbers, not codes. Whoever has a role for it can ask the server for one too ([ADR 0087](0087-running-the-server-from-the-app.md)). To take an invite back does not remove those who used it.

**What ran out or was used up is deleted** within an hour, with the old sessions.

In the app, the form for a new account has a field for the code, which may be left empty. If the server wants one or refuses it, the form says so there.

## Limits

- **An invite is not for a person.** Whoever sees the code first can use it. Few uses and a short time keep that small.
- **Nobody can see who came with which invite.** It would be good to know after trouble, but it is also data about who knows whom. That is for the step about moderation.
- **After a backup is restored,** invites that were used up or taken back since then hold again (ADR 0083), as long as their time is not over.
- **The code goes through the clipboard and whatever people send it with.** The field in the app shows it, unlike a password, and does not wipe it from memory.

## Alternatives considered

- **Short codes** of 8 characters or so are easier to say on the phone. They could be guessed, so they would need a limit for the whole server, with which one person could keep everyone else out.
- **Invites without an end.** They are forgotten and turn up again years later.
- **A signed code that says itself what it is good for,** with nothing in the database. It could not be counted or taken back.
- **The operator approves each new account.** It needs a place to do that, and people who wait. It may come later, beside invites.

## Testing

- **Against PostgreSQL 15 and 19:** uses, days, channels, codes that ran out, were used up or taken back, eight people at once who want the last use, and that the code is not in the tables. Over HTTPS also ten wrong codes at once, for which no password is hashed, and the eleventh, which has to wait. The program's commands, and signing up through the client.
- **The app's form** without a window: the code goes with a new account only, and the keyboard keeps its place when the form changes.
- **An independent review** found no way around the invites, also not with many sign-ups at once while invites were cleared and taken back. It found that the keyboard lost its place, and that two claims of this document had no test. Both are corrected.
- **36 defects** were put into the code on purpose, one at a time. The tests found 28 of them at first, and all after tests were added.
- **Not tried:** a real screen reader with the new field.
