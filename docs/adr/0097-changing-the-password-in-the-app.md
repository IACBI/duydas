# 0097. Changing the password in the app

- Status: Accepted
- Date: 2026-12-27

## Context

The server lets users change their password, ends all their sessions then and begins a new one for the device it was changed on (ADR 0069). The client library can ask for it. The app could not, so whoever thought that someone knew their password had to ask the operator.

## Decision

**Everyone has a page "Change password"** beside the channels, once the app knows from the server who they are. It has a field for the password of now and one for the new one, which can be shown. As when making an account, nobody types it twice: whoever can look at it does not need to.

**A field for a code is there if the account has two-step sign-in** (ADR 0094). It may have been turned on elsewhere without the app knowing yet. Then the server says that a code is needed, and the field appears with the keys in it. What was typed besides stays. If the field is empty, the app asks the server all the same: the operator may have turned codes off (ADR 0094), and the app does not hear of it at once.

**The app says what is wrong before it asks**: a field that is empty, or a new password that is too short or too long. The rules are the server's own, from `duydas-core`. What is wrong is said right below the field that it is about, and that field gets the keys, so both are in sight in a small window too.

**Afterwards there is only a sentence on the page.** It says that the password was changed and that the other devices are signed out. It is also beside the messages, if the user has left the page by then.

**An answer does not disturb whoever has gone on.** While the server is asked, the fields take nothing. Someone who left the page meanwhile, or came back to it and began anew, is told that the password was not changed, and the keys stay where they are. Otherwise the letters of a password could land in the field for the code, where everyone can read them.

**If no clear answer comes, the app says so and what to do.** The password may be changed, and this device signed out like the others, as nobody has the new session. The app does not ask again by itself: if it was changed, the session is gone, and the user would only hear that it is over. If the session turns out to be over, the form for signing in says too that the password may be the new one.

**When the server ends a session, the form for signing in has the server and the name in it**, and the keys are in the field for the password. A new password brings people there on all their other devices. Whoever signs out themselves, or was about to, still finds an empty form, as they may not be the only one at that computer.

**The live connection ends with the old session and comes back with the new one by itself.** Nothing had to be built for that: the client takes the new tokens before anything else can use the session.

## Limits

- **There is no list of devices** in which to sign out a single one. A new password signs out all of them.
- **The app does not say how good a password is**, only whether it is long enough (ADR 0069).
- **If the system's store for secrets does not take the new session**, nobody is told. The next start then finds the old one, and the user has to sign in again. That was so before for every renewal of the tokens.
- **If the user signs out or closes the window while the server is asked**, they do not learn whether the password was changed. The next time one of the two is right.
- **Messages that were not sent yet on the other devices are lost**, as whenever the server ends a session.
- **A server that is too busy to look at passwords** answers like one that failed, so the app says that the password may be changed although it is not.
- **The connection is shown as gone for about a second** after the change, and a screen reader says so.
- **If the system's store cannot be cleared when the server ends a session**, the app says that instead, and the form is empty.

## Testing

- The page without a thread, with and without a code: a change in every language and at several sizes; what is missing, every refusal and an unclear answer in the smallest window; an answer that comes after the page was left; and the field for the code coming and going.
- The threads against the small server in the test, which cuts the live connection: it comes back.
- In the real window on Windows with the real server, on PostgreSQL 15: a wrong password was refused and the right one taken after 0.4 seconds. The other device of the same user was signed out after one to two seconds and came back only with the new password. Messages went on in both directions on the device where it was changed.
- A screen reader changes it in the real window on Windows and Linux, with a code.
- Independent reviews found that what was wrong could be out of sight in a small window, that a late answer could move the keys while someone typed a password, and that the hint about the new password was gone as soon as the session was. All of that is corrected, with tests.
