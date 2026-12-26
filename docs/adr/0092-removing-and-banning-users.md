# 0092. Removing and banning users, and a record of who did what

- Status: Accepted
- Date: 2026-12-26

## Context

Someone who does harm has to be stopped by those who look after a server, and not only by the one who runs it. Until now they could take a person out of one channel at a time, and only the operator could keep someone from signing in, by changing their password. And nobody could see who had taken someone out or given them a role, which matters most when it was one of the helpers who did harm.

One server is one community (ADR 0059), so there is one place to be removed from.

## Decision

**Removing** takes someone out of all channels, and takes their roles and the invites that they made. It needs `kick-members`. They keep their account and stay signed in, and see an empty list. Anyone who may take people into a channel can take them into it again.

**Banning** does the same, ends all their sessions, and lets them sign in no more. It needs `ban-members`. Whoever has that permission also sees who is banned, since when and by whom, and can let someone back. Then they sign in with their old password, and have no channel and no role.

**For both one has to be above the other**, in the sense of ADR 0088. So nobody removes themselves, an administrator, or someone who may do the same as they.

**The account stays in either case**, as its messages are signed with it, and so does its name: nobody else can take it and pass for them.

**While someone is banned, they may do nothing**, not even what everyone may. That is in the one query that all permissions come from, so an invite of theirs that somehow stayed would not hold either. Nobody can give them a role or take them into a channel, the operator neither. In the app they count as no user then.

**Signing in tells only whoever has the password that an account is banned**: the server checks the password first. To everyone else it says the same as to a wrong password. Those who may ban see the list, and those who may take people into a channel or give roles are told that there is no such user.

**What someone does to someone else is written down**: deleting their message, taking them into a channel or out of one, giving or taking a role, removing, banning and letting back. The entry says when, who, to whom, and which channel, message or role. It is written in the transaction that does the thing, so there is neither one without the other. What one does to oneself, such as leaving a channel, is not in it, and neither is what a message said. The operator's commands write there too, without a name.

**Administrators can read the record, and the operator** with `duydas-server record`. Those with fewer permissions cannot: it would tell them of channels that they are not in, and those who were banned could learn from their friends who did it.

**It is kept for a year.** It is data about people, and after that nobody is served by it.

**Whoever does one of these things locks the user first**, then the invites, the channels and the roles. Signing in, changing a password, and what makes something that a ban takes away, such as an invite or a channel, lock the user too. So nothing that is under way at that moment is left over. Who is above whom is looked at once more after that, as the operator may have given the other a role meanwhile.

## Limits

- **The app gets the last 1000 who were banned**, and is told if there are more. The operator sees all of them.
- **A ban is for an account, not for a person.** With another invite, or on a server that is open to everyone, they can come back under another name. Addresses are not kept, and a ban by address would hit others who share it.
- **Their messages stay**, and have to be deleted one by one.
- **Administrators see the names of all channels in the record**, also of those that they are not in. They still cannot read them.
- **The record does not say what a removal or a ban took.** The roles and channels before it have to be put together from the entries before, or remembered.
- **Whoever may ban can also let back someone whom an administrator or the operator banned**, as nobody is below someone who may do nothing. The record says that they did.
- **An entry can come late to someone who reads the record page by page**, if it was being written at that moment. It is there when they open the record again.
- **That a role was made, changed or removed is not in the record**, only who was given it and from whom it was taken. If a role is removed, nobody is told who had it.
- **An administrator who does harm** can be removed only by the operator, who takes the role from them first or uses the commands. What they did is in the record.
- **Whoever has the database can change the record.** It is there against helpers who go too far, and not against the one who runs the server.
- **A restored backup brings back who was banned and who was not** (ADR 0083).
- **The app has no pages for this yet.** Someone who is banned is signed out there, and learns the reason when they sign in.

## Alternatives considered

- **Deleting the account.** Then its messages would have no author, or would go too, and someone else could take the name.
- **A ban that ends by itself.** That is good for a quarrel and can be added as a time. Letting someone back does the same for now.
- **A reason with each ban.** It is one more text about a person that others write. The helpers can say it in a channel of their own.
- **Showing the record to all helpers, each what they may see anyway.** That is more code and more to get wrong. An administrator can tell them.

## How it was tested

- Tests against PostgreSQL 15 and 19 cover what is taken away and what stays, who may do it to whom, what a banned user can still try, and the record with its pages and its end after a year.
- In one test someone is banned while they sign in, change their password, make a channel or an invite, or are taken into a channel or given a role, in both orders. Afterwards they have nothing. Two mistakes were made there on purpose, and it found both: one that did not wait for the ban, and two that waited for each other.
- Over HTTPS, a live connection loses its channels when its user is removed and ends when they are banned.
