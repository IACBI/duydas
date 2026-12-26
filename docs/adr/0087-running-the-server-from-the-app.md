# 0087. Running the server from the app: channels, who is in them, and invites

- Status: Accepted
- Date: 2026-12-26

## Context

Making a channel, taking someone into it and inviting people needs the operator, a terminal and the database's password (ADR 0072). A community has people for this who should have none of these. Roles say who they are (ADR 0086). What is missing are requests with which the app can ask.

This is the server's side. The app follows, and so do giving roles and moderation.

## Decision

| Request | Body | Answer | Who may |
|---|---|---|---|
| `GET /v1/me` | | `Me` | everyone |
| `POST /v1/channels` | `NewChannel` | `Channel` | `manage-channels` |
| `GET /v1/channels/{id}/members` | | `Members` | whoever is in the channel |
| `POST /v1/channels/{id}/members` | `NewMember` | 204 | `manage-channels`, and in the channel |
| `DELETE /v1/channels/{id}/members/{user}` | | 204 | the same, and everyone for themselves |
| `POST /v1/invites` | `NewInvite` | `MadeInvite` | `create-invites`, and in the channels it names |
| `GET /v1/invites` | | `Invites` | everyone, for their own; an administrator, for all |
| `DELETE /v1/invites/{id}` | | 204 | the same |

They are done like the other requests with a token, and share their limits (ADR 0071).

**No role opens a channel.** Whoever manages channels does so in those that they are in. Otherwise they could take themselves into any channel, and `administrator` would open all of them after all, which ADR 0086 rules out. For someone who is not in a channel, it is as if it were not there: 404, with or without a role.

**To invite is a permission of its own,** `create-invites`. Many communities let more people invite than manage. An invite brings new people into the channels it names without `manage-channels`, as that is what it is for.

**An invite is worth what its maker may at the time it is used.** If their role was taken, it does not hold. If they are not in a channel any more, new users are not in it either. Otherwise someone who was taken out of a channel could come back with a second account and an invite from before. The invites of the operator's commands have no maker, and hold as before.

**Whoever made an invite sees it and can take it back,** also when they may not invite any more; the list says then that it does not hold. Others do not see it, except administrators, who also see the numbers of its channels, but not their names. The code is only in the first answer (ADR 0085).

**What someone may is asked in the transaction that does it,** as in ADR 0086. Whoever is being taken out of a channel cannot take others in or out any more once that is done, and of two who take each other out in the same moment, one stays. `GET /v1/me` is for the app, so that it shows only what will work. The server does not rely on it.

**The gateway hears of it at once** (ADR 0070): whoever was taken into a channel gets a `Resync` for it, and whoever was taken out a `ChannelGone`. The change also leaves the note that the operator's commands leave (ADR 0072). So it is noticed too if the connection to the database breaks during the commit, and nobody knows whether the change was made.

**There are limits on how much there can be:** a user can make 100 channels, and no more are made in the app once there are 1,000, as many as the gateway looks at for a client. A user can have 100 invites that did not run out and are not used up, each for at most 100 channels. The operator's commands do not have these limits.

**A name that nobody has gets an answer of its own,** `NO_SUCH_USER`, so that a slip of the finger is noticed. Only those who may take people into the channel learn this.

## Limits

- **No manager is above another.** One can take another out of a channel, or an administrator. That needs ranks, which come with giving roles in the app.
- **Nobody can see yet who did what.** That comes with moderation.
- **A channel cannot be removed yet.** One that everyone left can only be reached with the operator's commands, and counts towards both limits. Ten people with `manage-channels` could together use up all 1,000.
- **Accounts that were made with an invite before its maker was taken out** stay in the channel, and nobody can see who brought them.
- **A change that is being made while a role is taken** may still go through, as with messages (ADR 0086).
- **Two channels or invites made in the same moment** may get past the limit by a few.
- **If the answer to a new channel or invite is lost,** the app does not know whether there is one. It looks at the list before it asks again. The code of such an invite is gone, but it can be taken back.
- **The list of members has no pages.** In a channel with 10,000 members it has about 200 KB.
- **After a backup from before this,** invites have no maker (ADR 0083).

## Alternatives considered

- **An administrator who manages all channels without being in them.** It is handy when a channel has nobody left. But they could then take themselves in, which nobody would expect of "does not open channels".
- **Taking an invite's channels away when its maker leaves one.** The rule would then have to be kept in each place that takes someone out. Asked at the time of use, it is kept in one.
- **A question before each invite is used,** answered by its maker. ADR 0085 leaves that for later.
