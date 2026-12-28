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
# Said by screen readers when they work again by themselves.
call-devices-work = Your microphone and speakers work again.
call-microphone-works = Your microphone works again.
call-speakers-work = Your speakers work again.
# Someone in a call, below the name of its channel.
# Variables:
#   $name (String) - their name
call-speaking = { $name } · speaking
call-muted = { $name } · muted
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
