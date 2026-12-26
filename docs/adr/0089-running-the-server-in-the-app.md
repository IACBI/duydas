# 0089. The app's pages for channels, people and invites

- Status: Accepted
- Date: 2026-12-26

## Context

The server lets users make channels, take people into and out of them, and invite, if their roles allow it (ADR 0087). So far only the operator's commands did any of it, as the app had no place for it. The app has a list of channels beside the messages of one of them (ADR 0081), no menus, and no windows on top of others.

## Decision

**There are three pages, and each takes the place of the messages:** a new channel, the people in the channel that is shown, and invites. The channels stay beside them, so nobody loses their place. A button on each page, or any channel in the list, brings the messages back.

**Only what the user's role allows is offered.** The buttons for a new channel and for invites are there only with the permission for it. Everyone sees who is in a channel with them, and can leave it. The app asks the server for the user's permissions whenever a connection is there, and again when the server refused something. That is only to show the right buttons: the server looks at each request itself. "Take out" is on everyone's row, although the server refuses it for people who may do as much as the user, and the page then says why. A server from before ADR 0087 does not know the question, so its users see none of these buttons.

**What changes something is asked for once.** If no answer comes, a second try could make a second channel or invite. So the app says that it may have been done, loads the list again, and leaves the rest to the user. There is one such request at a time, and its buttons do nothing until the answer is there. What the user types meanwhile stays. The same holds if an answer came that makes no sense, from the server or from something in front of it. Requests that still wait when the user signs out are dropped.

**Taking someone out, leaving, and taking back an invite ask first,** in the same place in the list. The keys are on the button that changes nothing, and what a screen reader calls it includes the question. Whoever is the last one in a channel is told that only the operator can bring them back.

**The code of an invite is shown once,** with the address of the server, each with a button to copy it. If another program keeps the clipboard, the page says that nothing was copied. The app keeps the code only in memory, until the user says that they have it or signs out. What was copied stays on the clipboard. Whoever looks at a channel meanwhile finds it on the page again.

**An invite leads into the channel that the user was looking at,** unless they choose others. That choice is for one invite: the next one starts again with the channel that is shown. An invite into no channel is possible, and the page says what that means. How many people and how many days are chosen from a few numbers, and one person and 7 days are chosen at first.

**A channel that was made opens as soon as the app hears of it,** unless the user has gone on to something else. Until then the page says that it is made, and makes no other.

**What came of it is one line on the page,** which a screen reader is told too. It names the channel, as the user may be looking at another one by then. If the user has left the page, they are told beside the messages what did not work, and that an invite is made, as its code is still to be passed on; that anything else worked, only the screen reader says. The keys go back to where the user goes on: the field, or the button that asked. If that place is gone, they go to the field of the page, to the button that closes it if there is none, or to the first channel. When others take the user out of a channel, the keys go nowhere: the user may be typing, and Enter would open something. The same holds if a field goes away because the user may not use it any more.

**A button's name can say more than the button shows.** "Take out" is on each row, and a screen reader says "Take out ada". The name begins with the words on the button, as speech input goes by those.

## Not covered

- Roles: giving them, and making them. Their pages came later (ADR 0090).
- The list of people is as it was when the page was opened, or when the user last changed it. The server does not tell the app about others who come and go.
- Nothing can be searched: neither in the list of people nor among those who have an account. Whoever adds someone has to know their user name.
- A channel cannot be renamed or deleted in the app. The operator has no command for that either.
- An invite is an address and a code to be typed or pasted, not a link that opens the app.
- An administrator who sees 1,000 open invites waits about 20 ms for each frame of that page, as all of them are laid out. The list of people has no such limit.

## Testing

- The pages without a thread, in every language and at three sizes: each request, by the keyboard and as a screen reader presses the buttons, also where they are not on the screen; which buttons each permission brings; the question before something is taken away; where the keys are after each step; words of their own for each reason that something did not work; lists that do not come; and answers that come after the user has gone on.
- The threads against a small server in the test: each request and its answer, a permission that is taken away meanwhile, a change whose answer is lost, which is not asked for again, a change that still waits when the user signs out, and an older server.
- The requests themselves against the real server on PostgreSQL.
