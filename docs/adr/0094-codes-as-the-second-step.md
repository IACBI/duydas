# 0094. Codes from an app as the second step of signing in

- Status: Accepted
- Date: 2026-12-27

## Context

Until now a password was all that someone needed for an account. People use the same one in several places, and tell it to a page that looks like the right one. Whoever has the password of an administrator can ban everyone and read the record.

## Decision

**Whoever wants to needs a code as well**, which an authenticator app on another device shows (TOTP, RFC 6238). It is off until the user turns it on. The codes have six digits and change every 30 seconds, and they are made with HMAC-SHA-1, as those apps take that for granted. SHA-1 is broken for signatures, but not for this: nobody can make a code without the secret. HMAC-SHA-1 comes from Mbed TLS, which has it for voice already.

**To turn it on, the user gives their password and gets a secret** of 160 random bits for the app, in base32. Nothing changes until they send a code from it, so nobody locks themselves out with an app that did not take it. A new password takes such a secret away. After ten wrong ones the secret is gone: someone at a computer that is signed in could otherwise guess until it is on, and lock its user out.

**Then they get ten recovery codes**, of 80 random bits each. One takes the place of a code, once. The server keeps only their SHA-256, which is enough for something that cannot be guessed (ADR 0069 does the same with tokens).

**A code is needed for signing in, for changing the password and for turning it off.** Someone who finds a computer signed in, and knows the password, can do neither of the last two. Refreshing tokens needs none, so nobody types a code each day.

**The server asks for the code only once the password is right**, and says so with `CODE_NEEDED`. The client then sends all of it again. To someone with a wrong password it says the same as for an account without this.

**Each code is taken once**, also if two come at the same moment, and none is taken that is older than the last. One step before and one after the present are taken too, as typing takes a while and clocks differ. The time is that of the database, as for all else that runs out.

**Wrong codes are counted in the database.** After ten in a row one is looked at every 15 minutes, and after a hundred none. Then the user needs a recovery code, which starts the count anew. A guess is right with a chance of 3 in a million, so whoever has the password and tries all hundred gets in with one of 0.03 %. This is on top of the limits for names and addresses (ADR 0071), where a wrong code counts like a wrong password, and unlike those it outlasts a restart. Recovery codes are neither counted nor held up in the database. The limits for names and addresses hold them up as well, for a minute at a time.

**The operator can turn it off for someone** who lost the app and the codes, with `duydas-server user drop-authenticator NAME`. A new password from the operator leaves it on.

## Limits

- **Whoever reads the database has the secrets** and can make codes. The server has to make the codes too, so it cannot keep only a hash. A key beside the database would be on the same machine and in the same backups for almost everyone who runs this. The passwords are still hashed.
- **It does not stop a page that passes everything on**: someone who types the password and the code there lets that page sign in once. Passkeys would, and need the system's own dialogs on three platforms.
- **Someone who has the password can hold up the codes** of its user by typing wrong ones. Recovery codes still work, and so does changing the password with one.
- **The count starts anew when the user signs in.** Against someone who does so every day, whoever has the password can try about a hundred codes a day, which is a chance of 0.03 % each day. The user is not told about wrong codes, although they mean that someone has the password.
- **Someone who has both the password and a session can turn it on** for a user who has not, and lock them out. The operator can help: a new password alone is not enough then.
- **Sessions from before go on** when it is turned on. Whoever thinks that someone else is signed in changes the password too, which ends them.
- **An administrator cannot demand it of others**, and does not see who has it.
- **That the operator turned it off is not in the record** (ADR 0092), as it is about signing in and not about what someone may do.
- **The app has no pages for this yet.**

## Alternatives considered

- **Codes by mail.** The server knows no addresses and sends no mail, and both would have to be looked after.
- **SHA-256 or eight digits.** RFC 6238 allows them, but some apps ignore what the address says and show wrong codes.
- **A ticket after the right password**, with which the client sends only the code. Then the password would not go over the wire twice, but the server would have one more thing to remember and to let run out.
- **No recovery codes, only the operator.** On a small server that would do, but operators sleep, and they lose phones too.

## How it was tested

- The codes are compared with the examples in RFC 6238, and the texts with those in RFC 4648.
- Tests against PostgreSQL 15 and 19 cover each request with no code, a wrong one, one that was used, one from too early or too late, and recovery codes; how wrong ones are counted; and four people who sign in with the same code at the same moment, of whom one gets in.
- Over HTTPS, the client library turns it on, signs in with a code, changes the password with a recovery code, and turns it off.
- 39 defects put into the code, 20 of them by a reviewer: nine went unnoticed at first, and are noticed now.
- Two independent reviews found that turning it on and off at the same moment left it off, two that waited for each other, a secret that could be guessed at without an end before it was on, and texts that were not wiped. All of it is corrected, with tests for all but the last.
- It has not been tried with a real authenticator app yet.
