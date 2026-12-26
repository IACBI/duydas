### Removing people from the server, banning them, and the record of what was done to others. Only
### what the user may do is offered.

# In place of the buttons next to a person in the list of a channel, after a click on "Take out", if
# the user may do more than one of these.
# Variables:
#   $name (String) - their user name
person-choose = What should happen to { $name }?
# The buttons below that question. The last two ask once more.
person-out-of-channel = Out of this channel
person-out-of-server = Out of the server
person-ban = Ban
# The last two next to a person, if it is all that the user may do, and what a screen reader calls
# them. Each has to begin with the same words as its button.
# Variables:
#   $name (String) - their user name
person-out-of-server-label = Out of the server: { $name }
person-ban-label = Ban { $name }
# The questions of the last two. The buttons that do it are called as above.
person-out-of-server-ask = Take { $name } out of all channels? Their roles and invites go too. They keep their account, and can be added again.
person-ban-ask = Ban { $name }? They are taken out of all channels, lose their roles and invites, and cannot sign in until someone lets them back. Their messages stay.
# What was done. Also said by screen readers.
person-out-of-server-done = { $name } is out of all channels.
person-banned = { $name } is banned.
person-server-not-allowed = You cannot do that to { $name }. You need the permission for it, and they have to be allowed less than you.

# Button below the list of channels for those who may ban, and the heading of its page.
bans-heading = Banned people
# Below that heading.
bans-hint = They cannot sign in. Ban someone from the list of people in a channel.
# In place of the list.
bans-none = Nobody is banned.
# Below the list, if the server has more than it tells the app.
bans-more = These are the last ones. Whoever runs the server can see all of them.
# Below each name.
# Variables:
#   $name (String) - who banned them
#   $date (String) - the day
ban-by = Banned by { $name } on { $date }
ban-by-operator = Banned by whoever runs the server on { $date }
# Button next to each name, and what a screen reader calls it. Both have to begin with the same words.
ban-lift = Let back
# Variables:
#   $name (String) - their user name
ban-lift-label = Let back { $name }
ban-lift-ask = Let { $name } sign in again? They are in no channel and have no role then.
ban-lifted = { $name } can sign in again.

# Button below the list of channels for administrators, and the heading of its page.
record-heading = Record
# Below that heading.
record-hint = What was done to people here. It is kept for a year.
record-none = Nothing yet.
# Button below the list. It adds what was done before.
record-more = Show older ones
# Said by screen readers once they are there.
# Variables:
#   $count (Number) - how many came
#   $countText (String) - the same, formatted for the locale
record-older =
    { $count ->
        [one] { $countText } older one is in the list.
       *[other] { $countText } older ones are in the list.
    }
# In place of a name, if it was done with a command on the server.
record-operator = Whoever runs the server
# What was done, each in one line.
# Variables:
#   $by (String) - who did it
#   $name (String) - to whom
#   $channel (String) - channel name without the leading #
#   $role (String) - the name of the role
record-deleted = { $by } deleted a message of { $name } in #{ $channel }
record-took-in = { $by } added { $name } to #{ $channel }
record-took-out = { $by } took { $name } out of #{ $channel }
record-gave-role = { $by } gave { $name } the role { $role }
record-took-role = { $by } took the role { $role } away from { $name }
record-removed = { $by } took { $name } out of the server
record-banned = { $by } banned { $name }
record-let-back = { $by } let { $name } back
# For what this version of the app does not know.
record-other = { $by } did something to { $name } that this app does not know
