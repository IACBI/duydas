### Running a server from the app: channels, who is in them, and invites. Only what the user may do
### is offered.

# Buttons below the list of channels. The first two are for those who may do it. Each opens a page
# in place of the messages, which has the same words as its heading.
channel-new = New channel
invites-heading = Invites
# Button next to the name of the channel that is shown. It opens the page with who is in it.
people-open = People
# Heading of that page.
# Variables:
#   $channel (String) - channel name without the leading #, e.g. "general"
people-heading = People in #{ $channel }
# Button on each of these pages that brings the messages back.
page-close = Back to the messages
# The same on the pages that are opened from the settings, which it brings back.
page-close-to-settings = Back to the settings
# In place of the channel's messages when a user who may make channels is in none.
no-channels-yet = You are not in any channel yet. You can make one.

# Label of the field for the name of a new channel.
channel-name = Name of the channel
# Below that field.
channel-new-hint = At first you are the only one in it. Then you can add people.
# Button that makes the channel.
channel-create = Create channel
# Once it is made. It opens by itself a moment later. Also said by screen readers.
# Variables:
#   $channel (String) - channel name without the leading #
channel-made = #{ $channel } is made.
# When the name of a new channel is empty or too long.
channel-name-wrong = A channel's name has 1 to 100 characters.

# Label of the field for the user name of someone who is to be added to the channel.
person-name = User name
# Button that adds them.
person-add = Add
# Button next to each person in the list, and what a screen reader calls it. Both have to begin
# with the same words.
person-remove = Take out
# Variables:
#   $name (String) - their user name
person-remove-label = Take out { $name }
# The same button next to the user themselves.
channel-leave = Leave
# In place of that button, after a click on it.
# Variables:
#   $name (String) - their user name
person-remove-ask = Take { $name } out of this channel?
channel-leave-ask = Leave this channel? Only someone who is in it can add you again.
# The same if nobody else is in it.
channel-leave-last-ask = Leave this channel? Nobody else is in it, so only whoever runs the server could bring you back.
# Name screen readers give the list.
people-list = People
# What was done. Also said by screen readers.
# Variables:
#   $name (String) - their user name
#   $channel (String) - channel name without the leading #
person-added = { $name } is in #{ $channel } now.
person-removed = { $name } is not in #{ $channel } any more.

# Text above the page of invites.
invites-hint = An invite lets people make an account on this server.
# Label of the choice of how many accounts can be made with it. The choices are numbers.
invite-accounts = For how many people
# Label of the choice of how many days it can be used. The choices are numbers.
invite-days = For how many days
# Above the channels, each of which can be chosen.
invite-channels = Channels they are in from the start
# Below them while none is chosen.
invite-no-channel = Without a channel, they see nothing until someone adds them to one.
# Button that makes the invite.
invite-create = Create invite
# Above the server's address and the code of the new invite, each with a button to copy it.
invite-made = Send these two to the people you invite. The code is shown only this once.
# When it is made while the user is on another page. It has the words of the button for that page.
invite-ready = The invite is made. Its code is under “Invites”.
copy = Copy
# What a screen reader calls these buttons. They have to begin with the same word.
copy-address = Copy server address
copy-code = Copy invite code
# Once it is on the clipboard. Also said by screen readers.
copied = Copied
# When it is not, because another program keeps the clipboard for itself.
not-copied = This could not be copied. Try again, or type it.
# Button that hides the code.
invite-done = Done
# Above the invites that can still be used.
invites-open = Open invites
# In place of them.
invites-none = There are none.
# How many more accounts can be made with an invite, and until when.
# Variables:
#   $count (Number) - how many; use only for choosing the plural form
#   $countText (String) - the same number formatted for display, e.g. "1,234"
#   $date (String) - a date, e.g. "January 5, 2027"
invite-left =
    { $count ->
        [one] For one more person, until { $date }
       *[other] For { $countText } more people, until { $date }
    }
# Who made it, for those who see the invites of others too.
# Variables:
#   $name (String) - their user name
invite-by = By { $name }
invite-by-operator = By whoever runs the server
# In the list of an invite's channels, after those that the user knows, or alone.
# Variables:
#   $count (Number) - how many more; use only for choosing the plural form
#   $countText (String) - the same number formatted for display
invite-more-channels =
    { $count ->
        [one] one more channel
       *[other] { $countText } more channels
    }
# In place of the channels if an invite has none.
invite-into-none = No channel
# Below an invite whose maker lost the permission to invite.
invite-holds-not = It does not work, because whoever made it may not invite any more.
# Button next to each invite, and what a screen reader calls it. Both have to begin with the same
# words.
invite-remove = Take back
# Variables:
#   $invite (String) - its channels, e.g. "#general, #games"
invite-remove-label = Take back: { $invite }
# In place of that button, after a click on it.
invite-remove-ask = Take this invite back? Whoever has it cannot use it then.
# Once that is done. Also said by screen readers.
invite-removed = The invite is taken back.

# On the button that takes nothing away, for screen readers, which say it when the question comes. It
# has to begin with the same word as the button, which is `cancel`.
# Variables:
#   $question (String) - the question, such as "Delete the role Guests?"
cancel-asked = Cancel: { $question }

# While a list is on its way.
list-loading = Loading…
# When it did not come. Below it is the button to try again.
list-failed = This could not be loaded.
# When something was not done, and why.
manage-not-allowed = You may not do this any more.
# When someone was not taken out of a channel.
# Variables:
#   $name (String) - their user name
person-not-allowed = You can't take { $name } out. That needs the right to manage channels, and only works with people who may do less than you.
# When an invite was not made.
invite-not-allowed = You may not invite any more, or you are not in one of these channels any more.
# When an invite was not taken back.
invite-gone = This invite is not there any more.
# Variables:
#   $name (String) - what the user typed as a user name
person-unknown = Nobody here has the user name “{ $name }”.
channels-too-many = There can't be any more channels, or you have made as many as one person can.
invites-too-many = You have as many open invites as one person can, or this one is into too many channels.
manage-too-fast = That was too many at once. Wait a little, and try again.
manage-unreachable = There is no connection to the server, so nothing was changed.
manage-may-be-done = The server gave no clear answer. It may have been done, so look before you try again.
manage-failed = The server could not do this.
