# 0093. Deleting messages, removing and banning in the app

- Status: Accepted
- Date: 2026-12-27

## Context

The server lets users delete messages, and those with a role for it remove and ban people, and it keeps a record of what someone does to someone else (ADRs 0091 and 0092). In the app there was no way to any of it, so whoever looked after a server had to ask the operator.

## Decision

**A message has a button "Delete"** at the end of its first line, if the user wrote it or may delete messages of others. It is quiet until the mouse is over it or it has the keys. The question is below the message, and the keys go to the button that cancels. The message goes once the server has said yes, and not before.

**With the keys the buttons on messages are not in the way.** A hundred messages would otherwise be a hundred steps from the list to the field below it. Tab goes from the list to the field, and goes to a message's button only if the arrow keys are on that message. What a screen reader reads for a message leaves the button out too.

**"Take out" next to a person asks what to do** if the user may do more than one thing: out of this channel, out of the server, or ban. The last two ask once more and say what they take away, as nothing brings that back. For whoever may do only one of the three, the button is that one. The three answers of that question are below each other, so that none is out of sight in a narrow window.

**A double click does not answer the question that it brings.** The first click puts the question under the mouse, and the second would press what is there now, which may be "Ban". So a button takes no click that is the second of a double click whose first one pressed another button or chose from a list, and the keys do not go to it either. This is so for all buttons of the toolkit. Pressing the same one quickly several times works as before. It counts as a double click for half a second and four pixels, whatever is set in the system.

**Two more pages:** who is banned, for those who may ban, with a button to let each one back, and the record, for administrators. The record comes 50 entries at a time, and a button adds older ones. Each entry is one sentence with its time, in the user's language. What this version does not know is said to be something that it does not know, and is not left out.

**The app offers what the kind of user may do, and the server decides about each case,** as with roles (ADR 0090). The app does not know who is above whom, so it offers "Take out" next to an administrator too, and says why if the server refuses. If a permission is lost while a page or a question is open that needs it, its contents go at once.

**A role can now have three more permissions in the app**, seven in all: deleting messages of others, removing people, and banning them.

## Not covered

- **Only people in a channel that the user is in can be removed or banned here.** The app has no list of all users. The operator's commands reach everyone.
- Deleting several messages at once, or all of one person.
- Searching the record.
- Of very many who are banned the page shows the last 1000, and says so.

## Testing

- The pages without a thread: what is offered to whom, each question and where the keys are after it, what the server refuses, a message, a person or a permission that is gone while a question about it is open, the record page by page and one that was loaded anew meanwhile, and a sentence for each kind of entry. They are drawn in every language and at several sizes.
- The threads against the small server in the test: each request and its answer.
- A screen reader on Windows and on Linux deletes a message in the real window, and reads the record.
- 34 defects put into the code: seven went unnoticed at first. Five are noticed now, and the other two were in conditions that were needed for nothing and are gone.
- An independent review, and a second one of the corrections, found that a double click could ban someone, buttons that were out of sight in a small window, and several ways for the keys to end up nowhere.
- The requests themselves are tested against the real server on PostgreSQL (ADRs 0091 and 0092).
