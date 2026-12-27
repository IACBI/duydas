### Looking for messages by their words.

# The first button below the list of channels, and the heading of its page.
search-heading = Search messages
# The name of the field, for screen readers.
search-label = Words to look for
# Above the field.
search-hint = Finds messages that have all of the words you type. The first two letters of a word are enough.
# Checkbox below the field. It is off for all channels.
# Variables:
#   $channel (String) - channel name without the leading #
search-only = Only in #{ $channel }
# Button next to the field.
search-find = Search
search-no-word = Type at least one word.
search-too-long = This is too long to look for.
# Above what was found, as the field can have other words by then.
# Variables:
#   $text (String) - what was looked for
#   $channel (String) - channel name without the leading #
search-for-all = “{ $text }” in all channels
search-for-in = “{ $text }” in #{ $channel }
# The server may be one that cannot search yet.
search-not-allowed = The server did not accept the search. It may be too old for it.
# In place of what was found, for example after the user left the channel or a backup was restored.
search-again = This search is out of date. Search again.
search-none = Nothing was found.
# What screen readers call the list of what was found.
search-list = Messages that were found
# Said by screen readers once the list is there. The second one is for when there are more than these.
# Variables:
#   $count (Number) - how many are in the list
#   $countText (String) - the same, formatted for the locale
search-found =
    { $count ->
        [one] { $countText } message was found.
       *[other] { $countText } messages were found.
    }
search-found-more =
    { $count ->
        [one] More than { $countText } message was found.
       *[other] More than { $countText } messages were found.
    }
# Button below the list. It adds older ones, and screen readers say then how many.
search-more = Show older messages
search-more-came =
    { $count ->
        [one] { $countText } older message is in the list.
       *[other] { $countText } older messages are in the list.
    }
# Button on a message in the list. It shows the message among those around it. The second one is what
# screen readers say.
# Variables:
#   $start (String) - the beginning of the message
search-show = Show
search-show-label = Show: { $start }

# The heading of the page with that message.
# Variables:
#   $channel (String) - channel name without the leading #
search-around-heading = Found in #{ $channel }
search-back = Back to the search
# Button that leaves the search and shows the channel.
# Variables:
#   $channel (String) - channel name without the leading #
search-open-channel = Open #{ $channel }
# On the message that was found, as others are around it.
search-this = The message you were looking for
search-gone = This message was deleted.
