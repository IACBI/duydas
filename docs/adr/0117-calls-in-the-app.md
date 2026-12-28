# 0117. Calls in the app

- Status: Accepted
- Date: 2026-12-28

## Context

The client can go into calls and come back into them by itself (ADR 0116), and the server tells who is in which one (ADR 0115). The app needs a way to join and leave, to see who is there and who speaks, to turn the microphone off, and to choose the devices. All of it has to work with the mouse, the keys and a screen reader.

## Decision

**A button beside the channel's name joins its call.** It is there if the server has calls, the user may join them, and there is a connection. Nobody gets into a call by looking at a channel.

**Who is in a call is below the channel's name in the list,** for all channels that the user is in, whether they are in that call or not. So they see where others are before they join. Each one is a name, and after it a word if they speak or are muted. The word is there and not only a color or a sign, because some people do not see colors and a screen reader reads words. Whoever may not speak is shown as muted. Of a channel that the user leaves nothing is kept, as nobody tells them when its call ends.

**The user's own call is at the bottom of the window's left side,** below everything that scrolls. It stays there on every page, in every channel, and while the app asks whether to sign out: whoever has an open microphone has to see that at any time, and be able to turn it off with one press. It says where the user is, and has two buttons, to mute and to leave.

**If a call ends without the user, it stays there and says why,** with buttons to join again and to close it. The call can end just as the user presses "Mute". So where that button and the one beside it were there is only the one that closes this, and never one that opens the microphone. Each reason that the client knows has a sentence that says what to do, as far as there is something.

**The keys go to the button that mutes** when the user joins, as the button that they pressed goes away. A second press on Enter mutes them, which does no harm. Muting holds from one call to the next, so for someone who is muted that button would open the microphone, and the keys go to the one that leaves. If the call ends while the keys are on one of its buttons, they go to the one that closes the message, except on the page for searching, where they go to the field for the words or to what was found. When the user leaves, they go to the composer, or on another page to where that page begins. The question before signing out has the keys on "Cancel".

**A screen reader hears** where the user is as that changes, that they are muted, that they can only listen or can speak again, what stops working and works again, and who comes and goes in the call that they are in. It does not hear who speaks: it would talk over them.

### Who speaks

The client measures it from the voices themselves (`Event::Speaking`): for others from what is decoded, and for the user from what is sent. A voice counts from about −50 dBFS on, and for 300 ms after that, so that a name does not flicker between two words. The server does not say who speaks. It cannot know, as only the clients decode the voices, and it need not know.

### The devices

**The microphone and the speakers are chosen from two lists,** which are there if the server has calls. The first entry of each is the system's default for calls, with its name if the system tells it. What was chosen is kept on this device with the other settings, by the system's identifier of the device and without its name, which can have the user's name in it.

**In place of a device that is not connected the default is used, if the user joins.** The list then says so in place of its name. The other way is to have no call until the user has chosen again. This is decided as the user presses the button, also if there is no connection just then. The choice stays for when the device is back.

**A call that comes back by itself opens only the devices that it had.** Whoever takes their headset with them, or whose headset runs out, is not to have the laptop's microphone and loudspeakers turned on because the network was gone for a moment. The client tries for as long as it does with any other trouble (ADR 0116), and then says that the device cannot be used. Whoever has not chosen a device gets the one that is the system's default by then.

**Another choice during a call has it begin anew with those devices.** That is a gap of about a second. To exchange one stream while the call goes on would save that, and is a lot of code for something that is seldom done.

**If a device stops working during a call, the app says which and what that means,** and offers to connect again. It looks once a second. It does not go on to another device by itself if the user has chosen one: that could be loudspeakers in a room full of people. If the default is in use, the system changes it, and the stream follows (ADR 0043).

**The lists are read anew** when the app connects, when its window gets the keys, and when a device stops working or works again. Whoever plugs in a headset and comes back to the window finds it there. The systems can tell of new devices too. That would be one more part for each system, for a list that is seldom open at that moment.

### The end

When the user signs out or their session ends, the call is told to end first. Nothing about the microphone waits for the server's answer, which can take a while.

## Alternatives

- **Voice channels apart from text channels,** as some other apps have them. ADR 0115 says why each channel can have a call.
- **A page for the call.** The user would have to go there to mute themselves, or have the buttons in two places.
- **Signs in place of words,** such as a microphone with a line through it. The toolkit draws text and has no icons yet. If it gets some, they can go beside the words.
- **Asking before the call ends when the app signs out or closes.** Whoever presses that wants it to end.

## Limits

- **There is no push-to-talk and no volume for each person yet.** Those are the next steps.
- **There is no sound when someone comes or goes.** Only a screen reader says it.
- **The user cannot try their microphone** without going into a call.
- **On macOS** the system asks whether the app may use the microphone. How that looks was not tried by hand, as the app has no package there yet.
- **If a headset is gone when a call breaks,** the user is out of the call after a while, also if only the microphone or only the speakers are gone. They can join again with one press.
- **Two devices with the same name** look the same in the list.

## Testing

- **The interface** without a window: joining, muting and leaving by mouse and keys in every language, at three sizes; who may join; the call beside other channels and pages; what comes late of a call that the user has left; who is there, who speaks, who comes and goes; each reason for an end; devices that stop working, are chosen, go away and come back; that no press which comes late opens the microphone; where the keys are after each step; long names in a small window.
- **From the buttons' commands to the devices,** which are played: joining with the ones that were chosen, muting, leaving, signing out.
- **The session's thread** against a small server that tells who is in a call and refuses to let the user in, so that no microphone is opened by it.
- **The settings:** devices are kept, and an identifier that does not fit into a line cannot write other settings.
- **As a screen reader** on Windows and Linux, in the real app: who is in a call, joining one that is full, reading why, and closing that.
- **Joining a real call** is tested in the client and the server (ADR 0116).
