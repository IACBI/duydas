### Conversation view and composer.

# Placeholder in the empty message box.
# Variables:
#   $channel (String) - channel name without the leading #, e.g. "general"
composer-placeholder = Message #{ $channel }
# Hint under the composer explaining keyboard shortcuts.
composer-hint = Enter to send · Shift+Enter for a new line
# Number of messages in a conversation.
# Variables:
#   $count (Number) - number of messages; use only for choosing the plural form
#   $countText (String) - the same number formatted for display, e.g. "1,234"
message-count =
    { $count ->
        [one] { $countText } message
       *[other] { $countText } messages
    }
# Unread mention badge text.
# Variables:
#   $count (Number) - number of unread mentions; use only for choosing the plural form
#   $countText (String) - the same number formatted for display
unread-mentions =
    { $count ->
        [one] One new mention
       *[other] { $countText } new mentions
    }
# Label of the button that sends the composed message.
composer-send = Send
# Name screen readers give the list of messages in a conversation.
message-history = Messages
# Above the list of channels that the user is in.
channels-heading = Channels
# In place of a channel when the user is in none.
no-channels = You are not in any channel yet. Ask whoever runs the server to add you to one.
# In place of the messages when the user was taken out of the channel they were looking at.
# Variables:
#   $channel (String) - channel name without the leading #, e.g. "general"
channel-left = You are not in #{ $channel } any more. Its messages are gone from this device.
# In place of the messages while they come from the server.
channel-loading = Loading messages…
# In place of the messages of a channel that has none.
channel-empty = Nobody has written here yet.
# In place of the name of someone whose name the server did not say.
# Variables:
#   $number (String) - the number the server knows them by
author-unknown = User { $number }
# Below a message of the user's that the server does not have yet.
message-waiting = Not sent yet
# Below a message of the user's that the server refused.
message-not-sent = Not sent
# Above the start of a message that the server refused, and two buttons. The message may be for
# another channel than the one on the screen.
refused-too-long = The server does not take this message, because it is too long:
refused-not-allowed = This message was not sent, because you may not write in its channel:
refused-other = The server did not take this message:
# Buttons below that.
message-retry = Send again
message-discard = Delete
# When the user sends a message that is longer than the server takes. It stays in the box.
message-too-long = This message is too long. Shorten it, or send it in parts.
# The connection to the server. "online" is only said by screen readers, once it is there.
connecting = Connecting to the server…
online = Connected
offline-unreachable = No connection to the server. { app-name } keeps trying, and sends what you write as soon as there is one.
offline-refused = The server cannot do anything for you at the moment. { app-name } keeps trying.
offline-not-trusted = This server can't prove that it is the one it says it is. { app-name } sends nothing to it, and keeps trying.
offline-not-duydas = There is no { app-name } server at this address at the moment. { app-name } keeps trying.
offline-replaced = Your session is in use somewhere else, so nothing new comes here. Close { app-name } there, and start it again here.

# Button on each message that the user may delete, and what a screen reader calls it. Both have to
# begin with the same words.
message-delete = Delete
# Variables:
#   $start (String) - the beginning of the message
message-delete-label = Delete: { $start }
# Below the message, after a click on that button.
message-delete-ask = Delete this message for everyone in the channel?
# Said by screen readers once it is gone.
message-deleted = The message is deleted.
message-delete-not-allowed = You cannot delete this message. Whoever wrote it may do as much here as you.
# A button on a message, which the user answers with what they write next. The second one is what
# screen readers say.
# Variables:
#   $start (String) - the beginning of the message
message-reply = Reply
message-reply-label = Reply: { $start }
# Above a message that answers another one.
# Variables:
#   $author (String) - who wrote the other one
#   $start (String) - the beginning of the other one
answers = In reply to { $author }: { $start }
answers-older = In reply to an older message
answers-deleted = In reply to a message that is deleted
# Buttons beside these: one goes to the message that is answered, the other has an older one come, of
# which "answers" then shows the beginning. The second one of each is what screen readers say, and has
# to begin with the same words.
# Variables:
#   $start (String) - the beginning of the message that is answered, or, to show it, of the answer
answered-go-to = Go to message
answered-go-to-label = Go to message: { $start }
answered-show = Show message
answered-show-label = Show message answered by: { $start }
# Above the box while the user answers a message. The button beside it is "cancel".
# Variables:
#   $author (String) - who wrote the message
#   $start (String) - the beginning of the message
replying = Replying to { $author }: { $start }
# A button on a message, which opens a row of emoji to put under it. The second one is what screen
# readers say, and has to begin with the same words.
# Variables:
#   $start (String) - the beginning of the message
message-react = React
message-react-label = React: { $start }
# An emoji under a message, and how many people put it there. Screen readers say it with the emoji's
# name in place of the emoji.
# Variables:
#   $emoji (String) - the emoji, or its name
#   $count (Number) - how many people
reaction = { $emoji } { $count }
# Said by screen readers after the user put an emoji under a message, or took it back.
# Variables:
#   $emoji (String) - the emoji's name
reaction-added = Added: { $emoji }
reaction-taken-back = Taken back: { $emoji }
reaction-not-allowed = You cannot react to this message any more.
# When something went wrong and the user is not at the messages any more.
reaction-uncertain = Your reaction to a message may not have been changed.
# What screen readers call each emoji.
emoji-thumbs-up = Thumbs up
emoji-thumbs-down = Thumbs down
emoji-heart = Heart
emoji-tears-of-joy = Laughing
emoji-party = Party
emoji-surprised = Surprised
emoji-crying = Crying
emoji-folded-hands = Folded hands
emoji-fire = Fire
emoji-eyes = Eyes
emoji-check-mark = Check mark
emoji-cross-mark = Cross mark
