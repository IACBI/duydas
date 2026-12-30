### Removing people from the server, banning them, and the record of what was done to others. Only
### what the user may do is offered.

# In place of the buttons next to a person in the list of a channel, after a click on "Take out", if
# the user may do more than one of these.
# Variables:
#   $name (String) - their user name
person-choose = What do you want to do with { $name }?
# The buttons below that question. The last two ask once more.
person-out-of-channel = Remove from this channel
person-out-of-server = Remove from the server
person-ban = Ban
# The last two next to a person, if it is all that the user may do, and what a screen reader calls
# them. Each has to begin with the same words as its button.
# Variables:
#   $name (String) - their user name
person-out-of-server-label = Remove from the server: { $name }
person-ban-label = Ban { $name }
# The questions of the last two. The buttons that do it are called as above.
person-out-of-server-ask = Remove { $name } from all channels? Their roles and invites are deleted too. They keep their account, and can be added again.
person-ban-ask = Ban { $name }? They are removed from all channels, lose their roles and invites, and can't sign in until the ban is lifted. Their messages stay.
# What was done. Also said by screen readers.
person-out-of-server-done = { $name } was removed from all channels.
person-banned = { $name } was banned.
person-server-not-allowed = You can't do that to { $name }. You need permission for it, every permission they have, and at least one more.

# Button below the list of channels for those who may ban, and the heading of its page.
bans-heading = Banned people
# Below that heading.
bans-hint = Banned people can't sign in. To ban someone, open the list of people in a channel.
# In place of the list.
bans-none = Nobody is banned.
# Below the list, if the server has more than it tells the app.
bans-more = Only the latest bans are shown here. Whoever runs the server can see all of them.
# Below each name.
# Variables:
#   $name (String) - who banned them
#   $date (String) - the day
ban-by = Banned by { $name } on { $date }
ban-by-operator = Banned by whoever runs the server on { $date }
# Button next to each name, and what a screen reader calls it. Both have to begin with the same words.
ban-lift = Lift ban
# Variables:
#   $name (String) - their user name
ban-lift-label = Lift ban: { $name }
ban-lift-ask = Let { $name } sign in again? They are in no channel and have no role then.
ban-lifted = { $name } can sign in again.

# Button below the list of channels for administrators, and the heading of its page.
record-heading = Audit log
# Below that heading.
record-hint = What was done to people on this server. Entries are kept for a year.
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
record-took-out = { $by } removed { $name } from #{ $channel }
record-gave-role = { $by } gave { $name } the role { $role }
record-took-role = { $by } removed the role { $role } from { $name }
record-removed = { $by } removed { $name } from the server
record-banned = { $by } banned { $name }
record-let-back = { $by } lifted the ban on { $name }
# For what this version of the app does not know.
record-other = { $by } did something to { $name } that this app does not know
