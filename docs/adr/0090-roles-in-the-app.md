# 0090. The app's pages for roles

- Status: Accepted
- Date: 2026-12-26

## Context

The server lets users give roles, and administrators make and change them (ADR 0088). So far that took the operator's command line. The app has pages for channels, people and invites that take the place of the messages (ADR 0089).

## Decision

**There are three more pages, under a button "Roles"** that is there for those who may give roles: the roles, the people who have one of them, and a form for a new role or one that is changed. They work like the other pages: what was done is one line, and taking something away asks first. If no answer comes, the app does not ask for a new role again by itself, as that could make a second one.

**The app offers what the kind of user may do, and the server decides about each case.** The buttons to make, change and delete roles are there only for administrators. Whether the user is above someone depends on all the roles of both. The app does not know those, so it offers to give and to take, and says why if the server refuses.

**Roles of administrators can only be looked at,** as only whoever runs the server decides who is one. The page says so. The role that everyone has can be changed, but it has no page with people, and it can be neither renamed nor deleted.

**A role is made of four permissions:** writing, inviting, managing channels, and giving roles. The others have a name already, but nothing on the server depends on them yet. If a role has one of those, or one that only a newer server knows, the list says that there is more, and changing the role in the app leaves it as it is.

**A role is changed only as it is now.** Saving sends the name and all permissions, so a form that began with an old list would give back what someone has just taken away. The list is therefore asked for again when the form opens, and nothing can be saved before it is there. When it comes, what the user has changed in the form stays, and the rest becomes what the server says. If it does not come, the form says so and offers to try again. Whoever presses Enter too early is told that it is still loading. While a change is on its way, no form for changing a role can be opened.

**The keys do not go to a button while someone may be typing.** If a field goes away because of what others did, nothing has the keys. The next space or Enter would otherwise press something, and the letters after it would go into a message. An answer closes a form only if the form still has what was saved, and then the button for a new role has the keys.

**One can give up a role of one's own.** The question says that only someone else can give it back. Whoever loses the right to a page while it is open sees that instead of its contents, and the keys go to the button that closes it, unless the user may have been typing.

## Not covered

- Two administrators who change the same role at the same time: what is saved last holds, as a whole. The app does not learn of what others change after the form was opened.
- Seeing all the roles of one person. The pages go from the role to its people.
- Who gave a role. That comes with moderation (ADR 0088).

## Testing

- The pages without a thread: what each kind of user sees, each request, where the keys are after each step, words for each reason that something did not work, a permission that is lost while a page is open, a role or person that is gone meanwhile, answers that come while the user is in another form, and permissions that the app does not know. They are drawn in every language and at each size.
- The threads against the small server in the test: each request and its answer, and that the app asks what the user may do after a change that could concern them.
- The requests themselves are tested against the real server on PostgreSQL (ADR 0088).
