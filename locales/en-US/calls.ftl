### Calls: voice in a channel.

# Button beside the name of a channel.
call-join = Join call
# Below the channels while the user is in a call, or on the way there.
# Variables:
#   $channel (String) - channel name without the leading #, e.g. "general"
call-joining = Joining the call in #{ $channel }…
call-in = In the call in #{ $channel }
# Buttons below that. The first turns the user's microphone off, the second turns it on again.
call-mute = Mute
call-unmute = Unmute
call-leave = Leave call
# Said by screen readers after a press on them.
call-muted-now = Your microphone is off.
call-heard-now = Your microphone is on.
call-left = You left the call.
# Below that, if the user's roles do not let them speak.
call-listen-only = You can only listen in this call.
# Said by screen readers when they do again. After it comes whether the microphone is on.
call-may-speak = You can speak in this call now.
# The same if a device stopped working during the call, with a button that has the call begin anew
# with the devices that are there now.
call-microphone-broken = Your microphone stopped working. The others cannot hear you.
call-speakers-broken = Your speakers stopped working. You cannot hear the others.
call-reconnect = Reconnect
# The same for whoever talks only while they hold a key: which one, and that they hold it.
# Variables:
#   $key (String) - what the key is called, e.g. "F8"
call-hold-key = Hold { $key } to talk.
# If the user's system knows the key and the app does not. There may be none.
call-hold-system-key = Hold your push-to-talk key to talk. You can set it in your system's settings.
call-talking = The others can hear you.
# What keeps the key from working. Each is followed by a button to reconnect, which tries it again.
call-key-none = You have no push-to-talk key, so nobody hears you. Choose another way to talk, or reconnect.
call-key-taken = Another program uses your push-to-talk key, so nobody hears you. Choose another one.
call-key-unsupported = Your system does not let { app-name } use a push-to-talk key, so nobody hears you.
# Said by screen readers when they work again by themselves.
call-devices-work = Your microphone and speakers work again.
call-microphone-works = Your microphone works again.
call-speakers-work = Your speakers work again.
# Someone in a call, below the name of its channel.
# Variables:
#   $name (String) - their name
call-speaking = { $name } · speaking
call-muted = { $name } · muted
# The same, and how loud the user hears them, if they changed that.
# Variables:
#   $member (String) - one of the two above, or only the name
#   $volume (String) - call-volume-none or call-volume-percent
call-member-volume = { $member } · { $volume }
# Label of the list with how loud the user hears someone. It opens with a press on their name.
# Variables:
#   $name (String) - their name
call-volume-of = Volume of { $name }
# What a screen reader says of their name in a call, as a press on it opens that list.
# Variables:
#   $member (String) - one of the above, but never call-speaking
call-volume-change = { $member }, change volume
# The user does not hear them at all. Nobody else knows.
call-volume-none = silent for you
# Variables:
#   $percent (String) - formatted for the language, e.g. "150"; 100 is as loud as the voice comes
call-volume-percent = { $percent }%
# Said by screen readers when someone comes into the call that the user is in, or leaves it.
call-came = { $name } joined the call.
call-went = { $name } left the call.
# Why the user is in no call any more, or did not get into it, and two buttons below that.
call-error-not-allowed = You cannot be in this call.
call-error-full = This call is full.
call-error-too-fast = You joined calls too often in a short time. Wait a moment.
call-error-elsewhere = You joined a call on another device.
call-error-no-voice = This server has no calls.
call-error-microphone = Your microphone cannot be used. Check whether it is connected, whether another program is using it, and whether your system lets { app-name } use it.
call-error-speakers = Your speakers cannot be used. Check whether they are connected and whether another program is using them.
call-error-no-way = Voice does not get through to the server. The network you are in may not allow it.
call-error-offline = The call ended because the connection to the server was lost.
call-error-other = The call ended because something went wrong.
call-join-again = Join again
call-close = Close
