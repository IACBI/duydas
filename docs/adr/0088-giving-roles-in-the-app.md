# 0088. Giving roles in the app: nobody gives more than they have

- Status: Accepted
- Date: 2026-12-26

## Context

Roles say what someone may do (ADR 0086), and so far only the operator makes and gives them. If others are to do so in the app, one question comes first: what keeps someone from giving themselves more than they have, or from taking away what those above them have?

Discord and others put the roles in an order that somebody keeps by hand. Whoever gives roles can only touch those below their own highest one. Such an order can contradict what the roles allow, and then a role far below can be the way up.

## Decision

**Above is who may do everything that the other may, and more.** This follows from the permissions, so there is no order to keep and none to get wrong. Of two people who each may do something that the other may not, neither is above the other. The same holds for two who may do the same.

| Request | Body | Answer | Who may |
|---|---|---|---|
| `GET /v1/roles` | | `Roles` | `manage-roles` |
| `POST /v1/roles` | `NewRole` | `Role` | an administrator |
| `PUT /v1/roles/{id}` | `NewRole` | 204 | an administrator |
| `DELETE /v1/roles/{id}` | | 204 | an administrator |
| `GET /v1/roles/{id}/members` | | `Members` | `manage-roles` |
| `POST /v1/roles/{id}/members` | `NewMember` | 204 | `manage-roles`, and above the user, also after it |
| `DELETE /v1/roles/{id}/members/{user}` | | 204 | `manage-roles`, and above the user, or their own |

**One gives roles to those whom one is above, and stays above.** What counts is all that the other may do with the new role: their other roles and `everyone` too. If only the role itself were looked at, one could give two that together are as much as one has. So nobody can make others who may do as much as they may, and nobody can give themselves anything.

**One takes roles from those whom one is above.** Whoever has `manage-roles` can also lay down their own. The same holds now for taking someone out of a channel (ADR 0087): before, two managers could throw out each other, and also an administrator.

**Only administrators make, change and remove roles.** To change a role changes what many people may do at once, also of some who are above. An administrator is above all who are not one.

**Only the operator decides who is an administrator** (ADR 0072). In the app no role can be given this permission, and one that has it can be neither changed, removed, given nor taken there. The same holds for a role with a permission that only a newer version of the server knows. Two administrators are equal, so neither can take a role from the other, or take them out of a channel. But each can change and remove the other roles, and take back anyone's invites. If one is not to be trusted any more, that is for whoever runs the server.

**In the app, roles change one after another.** Each request takes the same lock before it looks. So a role that someone is making stronger is not given by another who may not give the stronger one. The operator's commands do not take this lock. What they change in the same moment counts as if it had come just before or just after: a request holds on to the role that it is about, and reads what both users may do at once.

**There are at most 100 roles** for one more to be made in the app.

## Limits

- **What someone gave stays when their own role is taken,** unlike their invites. An administrator or a manager who is no longer trusted may have given roles to an account of their own. So the operator can see who has a role, with `role members`, and the guide says to look.
- **Whoever has `manage-roles` and nothing else can give almost nothing:** only what `everyone` has anyway. The role needs what they are to give as well.
- **Someone with a permission of their own cannot be touched** by a manager who does not have it, not even to give them one more role. An administrator can.
- **The lists have no pages.** With 10,000 users who have almost all of 100 roles, the list of roles took between 0.06 and 0.6 seconds in a review.
- **Nobody can see yet who gave a role.** That comes with moderation.
- **The app does not hear that someone's roles changed.** It asks for `GET /v1/me` again.

## Alternatives considered

- **An order that is kept by hand.** It says more, such as who of two equals decides. But it has to be stored, changed and shown, and the rule against giving more than one has is needed besides.
- **Whoever gives roles may also make them,** below their own. Then changing a role would have to look at everyone who has it. An administrator can do it without that.
