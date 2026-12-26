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
