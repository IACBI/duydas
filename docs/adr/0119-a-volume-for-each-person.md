# 0119. A volume for each person

- Status: Accepted
- Date: 2026-12-28

## Context

In a call some are too loud and others too quiet, as each has another microphone and sits at another distance from it. The app has one volume for all of them, that of the system. The user wants to make one person louder or quieter without the others, or not to hear someone at all.

## Decision

**A press on someone's name in the user's own call opens a list with how loud the user hears them:** silent, 25, 50, 75, 100, 150 and 200 %. 100 % is the voice as it comes. Anything else is shown beside their name, so nobody wonders later why they do not hear someone. The user's own name has no list, and nor has anyone in a call that the user is not in.

**The keyboard goes to the list when it opens,** so that a screen reader says what it is and nobody has to look for it. A second press on the name closes it. If the person goes away meanwhile, the keyboard goes to the name of the call's channel, and the list does not open by itself when they come back. It does not go to where messages are written, as an Enter meant for the list would send what was begun there.

**A screen reader does not hear at the name that someone speaks.** It may read a name that has the keyboard each time it changes, which would be with every sentence. The user hears who speaks.

**Only the user hears the difference.** Nothing about it is sent, neither to the server nor to that person. Someone who is silent for the user is still shown as speaking.

### In the voice

**Each voice is made louder or quieter before all are mixed.** The mix is cut off at full level afterwards, as before, and the echo canceller is told what is really played (ADR 0056).

**The voice knows sources and not people.** A person has another source each time they join. The app knows who has which one, and tells the call the volumes by source when the server says anew who is there and when the user changes one. The server gives no two voices the same source, so the app tells those of all calls it knows of, and need not begin anew when the user goes from one to another.

### What is kept

**The volumes are kept in the app's settings,** by the number that a person has on the server, which stays the same if their name changes. They are for one user on one server. If somebody else signs in, or the user does elsewhere, they do not count there, and are gone once a volume is set there.

**They are gone when the user signs out,** as they say whom the user talked with. For a session that is not kept on this device they are not written at all, and end with it. If a session that is kept ends by itself, they stay for when the user comes back.

**No other user of the computer can read the file with the settings.** Until now nothing in it was private.

**No more than 200 are kept.** With more, the one that was changed longest ago is forgotten.

## Alternatives

- **A slider.** The toolkit has none. It would need a role, a value and actions of its own for the screen readers of three systems, and fine steps that nobody hears. A list works with keys and screen readers already.
- **On the server,** so that all devices of the user have the same. Then the server would know whom someone does not want to hear. Another device also has other speakers.
- **Making all voices equally loud by itself.** That helps too, but takes nobody's place who is to be louder than others. It can still come, below this.
- **More than 200 %.** What is loud in a voice would be cut off, and so would the noise be louder.

## Limits

- **At 150 and 200 %** a voice that is loud already is distorted, as the mix is cut off at full level.
- **When someone joins,** the server tells of them and passes on their voice on two ways. If the voice came first, it would be heard as it comes for a moment.
- **Other devices of the user** do not know the volumes.
- **On a page in place of the messages** there is nothing that takes the keyboard when the person whose list has it goes away. The next Tab begins at the top of the window.
- **An app from before this** drops them when it saves the other settings.

## Testing

- **The mix:** each source by itself, those that are not named, silence, and values that make no sense.
- **The call:** volumes from before it, during it and for one that comes back.
- **The interface:** who has a list, what is told to the call when people come, go and come back with another source, choosing with the keys, where the keyboard goes, what is kept, and signing out.
- **The settings:** another server or user, too many, and that all of them fit into the file.
- **Not tested by ear** with several people.
