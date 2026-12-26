# 0086. Roles: what someone may do, beside which channels they are in

- Status: Accepted
- Date: 2026-12-26

## Context

Until now, whoever is in a channel may read and write there, and everything else is up to the operator. A community wants channels in which only some write, and people who help to run it. The flags for that are in `duydas-core` since Phase 0 (ADR 0012), but nothing asked for them. This is the ground on which moderation and managing the server from the app will stand, so it comes before them.

## Decision

**Two questions, two answers.** Which channels someone reads is decided by being in them, as before (ADR 0067). What they may do is decided by their roles, and is the same in all their channels. To write, someone has to be in the channel and have a role with `send-messages`.

**A role is a name and a set of permissions.** A user may have several and may do what any of them allows. No role takes anything away, so the order of roles says nothing.

**One role is everyone's.** It is called `everyone`, exists from the start, and cannot be removed, given or taken. Its permissions can be changed, but it cannot have `administrator`: today that would be no more than writing, and with a later version every account could remove the others. At first it has `send-messages`, so an upgrade changes nothing for anyone.

**`administrator` is all permissions, also those that come later.** It does not open channels: an administrator reads only those that they are in. Whoever runs the database can read everything anyway, but someone with a role should not do so without the others seeing that they are there.

**A role can only have permissions that something asks roles for.** Today these are `send-messages`, `manage-channels`, `create-invites` ([ADR 0087](0087-running-the-server-from-the-app.md)), `manage-roles` ([ADR 0088](0088-giving-roles-in-the-app.md)) and `administrator`. The others are refused by name. An operator who took someone's right to write in a call, or gave them the right to remove others, would think that it works.

**It is looked at where the thing is done.** `store::send_message` reads the author's roles in the transaction that writes the message, after it got the lock on their membership. It is a statement of its own, because one that waits for a lock goes on with what it saw of other tables before the wait. Nothing is kept in the server's memory, so a change by a command holds from the next message on, and there is nobody to tell. A message that is written already is still confirmed when it is sent again (ADR 0066).

**ADR 0012 wants one `authorize(resource, action)`.** `role::of_user` is the one place that says what a user may do, and each function of the store that does something for which a role is needed asks it. Those that read ask only for the membership. A function in front of them all would have to name each resource, and would answer before the transaction, in which it has to be asked again.

**The operator makes roles, with commands** (ADR 0072): `role add`, `role list`, `role set`, `role give`, `role take` and `role remove`. `role set` gives the whole set and not a difference, so what is on the screen is what holds. A role without permissions has to be asked for with `none`, because `role set everyone` could also be meant as a question.

In the app nothing changes yet. A message that someone may not write stays with them, with the reason, as when they were taken out of the channel (ADR 0081). The gateway tells the two apart: only after the latter does it look up again which channels the user is in (ADR 0070).

## Limits

- **The app does not know beforehand who may write.** The field for a message is there, and the server's refusal comes after sending.
- **Roles are the same in every channel.** "Only the team writes in announcements, and everyone in the others" cannot be said yet: a user without `send-messages` writes nowhere.
- **A message that is being written while a role is taken may still arrive,** also just after the command has ended. To take someone out of the channel is stricter: once that is done, nothing more of theirs is written there.
- **No role is above another by a number.** Who may do something to whom in the app follows from what they may do ([ADR 0088](0088-giving-roles-in-the-app.md)).
- **After a backup is restored,** roles are as they were then, and who has them (ADR 0083). If it is from before there were roles, everyone may write.

## Alternatives considered

- **Rights for each channel and role now.** They answer the case of announcements, but with "allow", "deny" and "as before" for each pair, which people get wrong. They need a screen that shows what comes out. The tables can take them later.
- **`view-channel` as a right that opens channels.** Then there would be two ways into a channel, and the gateway, which goes by who is in it (ADR 0070), would have to follow both.
- **Roles in the gateway's memory.** It saves one short question for each message, and needs a way to tell the gateway of each change, which can fail.
- **Fixed roles** such as "moderator". Each community divides the work differently.

## Testing

- **Against PostgreSQL 15 and 19:** who may write with which roles, unknown permissions, making, changing, giving, taking and removing roles, a role that is taken while a message waits, one that is removed while it is given, and the commands with a server that runs.
- **In the gateway's simulation:** whoever may not write goes on reading, and nothing is looked up again.
- **An independent review** found no way to write without the permission or outside a channel. Four writers and four threads that changed roles and members for 15 seconds did not block each other. It found that the guide did not mention roles after a restored backup, that `role set everyone administrator` was accepted, that the gateway looked up the channels after each refusal, and that the order of the checks had no test. All are corrected.
- **42 defects** were put into the code on purpose, one at a time. The tests of the first version missed five of them, four of which the review had found. They catch all of them now.
