# 0079. Signing in: a form, and one thread that has the session

- Status: Accepted
- Date: 2026-12-25

## Context

The client can sign in, keep the session and go on with it (ADR 0073, ADR 0074). The app has to offer that. Everything the session does may wait: for the network, for the disk, or for a user whom the system asks to open its store for secrets. The interface must not wait with it.

## Decision

**One thread has the session.** The interface sends it commands (go on with the last session, sign in, sign out) and gets events back as messages. It does one command after another. The app's state, its update and its view stay as they were: tests put any event in and need no server.

**The app starts where it was left.** The first thing it does is to look into the system's store. If there is a session, the user is signed in, also without the network. If the store does not open, the session may still be there: the form says so, offers to try again, and can be used meanwhile.

**The form asks for the server, the name and the password.**

- The server is whichever one the user chose, so its address is a field like the others. `https` is added if they leave it out.
- What can be checked here is checked before anything is sent: the address, the name, and for a new account the length of the password. An existing password is never measured, as another server may have had other rules.
- Whatever is wrong is said in words of its own, also to a screen reader, and the keys go to the field where it is corrected.
- The user can end the wait for the server. If its answer had come already, the app signs out again, as nobody wanted that session any more.
- While the form waits, it takes no input. So what is on the screen is what was sent, and no answer meets a form that has moved on.

**Three texts say more than that it failed.**

- If the connection breaks while an account is made, it may exist. The form says so and suggests signing in.
- If the server could not show that it is the right one, the text says that nothing was sent to it.
- If the session could not be taken out of the system's store when signing out, the text says that it is still there, and offers to try again.

**The app runs once for each user.** Two apps with one session would end it (ADR 0073). A lock on a file in the app's folder keeps the second one from the session, and it only says that the app is open already. If the folder cannot be made or locked, the app goes on without: that is rare, and it would otherwise keep people out.

**The session is named after the system,** as "Windows". The computer's own name often has the name of its owner in it, which the server need not know.

**`DUYDAS_TEMPORARY`** has the app keep nothing: the session ends with it, and it runs beside others. The tests that start the real app use it, so they never see the session of whoever runs them.

**The toolkit** got two things for this: an app is told when it starts, which is when it can get a sender for its threads (`App::started`), and it can send the keys to a field (`TextEditor::focus`).

## Not covered

- After signing in there is still the conversation that stays on the screen. Channels, their history and writing come next. A session that the server ended is noticed then too.
- The second app does not bring the window of the first to the front.
- The address of the last server is not remembered after signing out.
- Changing the password, and seeing the sessions on other devices.

## Testing

- The app without a window, in every language and at three sizes: signing in with the keyboard alone, every reason why it did not work, ending the wait, the answer that comes too late, trying the store again, and signing out.
- The thread against servers in the test: one that signs in, ones that refuse, one that is no Duydaş server, one that never answers, and none at all.
- The real app against such a server, driven through UI Automation on Windows and AT-SPI on Linux as a screen reader does it: it signs in, writes, changes the language and signs out. The password is not told on the way.
- On macOS, CI runs the first two and starts the app. Nobody has signed in there by hand yet.
