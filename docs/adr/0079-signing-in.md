# 0079. Signing in: a form, and one thread that has the session

- Status: Accepted
- Date: 2026-12-25

## Context

The client can sign in, keep the session and go on with it (ADR 0073, ADR 0074). The app has to offer that. Everything the session does may wait: for the network, for the disk, or for a user whom the system asks to open its store for secrets. The interface must not wait with it.

## Decision

**One thread has the session.** The interface sends it commands (go on with the last session, sign in, sign out) and gets events back as messages. It does one command after another. The app's state, its update and its view stay as they were: tests put any event in and need no server.

**The app starts where it was left.** The first thing it does is to look into the system's store. If there is a session, the user is signed in, also without the network. If the store does not open, the session may still be there: the form says so and offers to try again. That stays until it worked, whatever else the user does in the form.

**The form asks for the server, the name and the password.**

- The server is whichever one the user chose, so its address is a field like the others. `https` is added if they leave it out.
- What can be checked here is checked before anything is sent: the address, the name and the length of the password. That an existing password is short is no reason to refuse it, as the rules may have been others when it was made.
- Whatever is wrong is said in words of its own, also to a screen reader, and the keys go to the field where it is corrected. The words are next to that field, and a small window shows them together.
- The user can end the wait for the server. If its answer had come already, the app signs out again, as nobody wanted that session any more.
- While the form waits, it takes no input. So what is on the screen is what was sent, and no answer meets a form that has moved on.

**Three texts say more than that it failed.**

- If the server gives no clear answer while an account is made, or the user ends that wait, the account may exist. The form says so and suggests signing in.
- If the server could not show that it is the right one, the text says that nothing was sent to it.
- If the session could not be taken out of the system's store when signing out, the text says that it may still be there, and offers to try again.

**Signing out begins on the device.** First the session is taken out of the system's store, then the server is told, on a thread of its own. In the other order, whoever closed the window while a slow server was being told would have been signed in again at the next start. If the app ends before the server knows, the session stays in its list until its time is over, but nobody has the tokens for it any more.

**The app runs once for each user.** Two apps with one session would end it (ADR 0073). A lock on a file in the app's folder keeps the second one from the session, and it only says that the app is open already. If the folder cannot be made or locked, the app goes on without: that is rare, and it would otherwise keep people out.

**The session is named after the system,** as "Windows". The computer's own name often has the name of its owner in it, which the server need not know.

**`DUYDAS_TEMPORARY`** has the app keep nothing: the session ends with it, and it runs beside others. The tests that start the real app use it, or a profile, so they never see the session of whoever runs them.

**`DUYDAS_PROFILE`** gives the app a session and a cache of their own under that name, beside the usual ones. It is for trying with two users on one machine, and for measuring how long a start takes with a channel from the last time. A name that is not 1 to 32 of `a-z`, `0-9` and `-`, or that Windows keeps for a device, ends the app: it is part of a folder's name, and the usual session is not what was asked for. The app says why on the standard error, which nobody sees of a release build on Windows. (Added on 2026-12-26.)

**The toolkit** got three things for this: an app is told when it starts, which is when it can get a sender for its threads (`App::started`), and it can send the keys to a field (`TextEditor::focus`). A container can also ask to be shown whole when something in it takes the keys (`Container::whole`).

## Not covered

- After signing in there is still the conversation that stays on the screen. Channels, their history and writing come next. A session that the server ended is noticed then too.
- The second app does not bring the window of the first to the front.
- The address of the last server is not remembered after signing out.
- Changing the password, and seeing the sessions on other devices.
- Whoever ends a wait while Windows asks an authority about the server's certificate still waits until that is over, which can take seconds (ADR 0073). The same goes for a password store on Linux that asks the user whether to open.
- If a store on Linux takes neither the new session nor the old one's end, the app says that the next start asks for the password, but goes on with the older session then.

## Testing

- The app without a window, in every language and at three sizes: signing in with the keyboard alone, every reason why it did not work, ending the wait, the answer that comes too late, trying the store again, and signing out.
- The thread against servers in the test: one that signs in, ones that refuse, one that is no Duydaş server, one that never answers, and none at all.
- The real app against such a server, driven through UI Automation on Windows and AT-SPI on Linux as a screen reader does it: it signs in, writes, changes the language and signs out. The password is not told on the way.
- An independent review found that closing the window while signing out left the user signed in, that the server was not told of a session whose sign-in had been ended too late, that the offer to try the store again could be lost, and that nobody was told of an account that may have been made. All of it is corrected, and has tests. A second look at the corrections found that one of those tests could pass without them, and that a store could stay on offer to be tried again with nothing left to try.
- On macOS, CI runs the first two and starts the app. Nobody has signed in there by hand yet.
