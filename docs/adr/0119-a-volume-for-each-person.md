# 0119. A volume for each person

- Status: Accepted
- Date: 2026-12-28

## Context

In a call some are too loud and others too quiet, as each has another microphone and sits at another distance from it. The app has one volume for all of them, that of the system. The user wants to make one person louder or quieter without the others, or not to hear someone at all.

## Decision

**A press on someone's name in the user's own call opens a list with how loud the user hears them:** silent, 25, 50, 75, 100, 150 and 200 %. 100 % is the voice as it comes. Anything else is shown beside their name, so nobody wonders later why they do not hear someone. The user's own name has no list, and nor has anyone in a call that the user is not in.

**Only the user hears the difference.** Nothing about it is sent, neither to the server nor to that person. Someone who is silent for the user is still shown as speaking.

### In the voice

**Each voice is made louder or quieter before all are mixed.** The mix is cut off at full level afterwards, as before, and the echo canceller is told what is really played (ADR 0056).

**The voice knows sources and not people.** A person has another source each time they join. The app knows who has which one, and tells the call the volumes by source whenever that changes. The server gives no two voices the same source, so the app tells those of all calls it knows of, and need not begin anew when the user goes from one to another.

### What is kept

**The volumes are kept in the app's settings,** by the number that a person has on the server, which stays the same if their name changes. There is one server at a time in the app, and the volumes are for that one. If the user sets one on another server, those of the first are gone.

**They are gone when the user signs out,** as they say whom the user talked with. They are not written at all for a session that is not kept on this device. If the session ends by itself, they stay for when the user comes back.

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
- **An app from before this** drops them when it saves the other settings.

## Testing

- **The mix:** each source by itself, those that are not named, silence, and values that make no sense.
- **The call:** volumes from before it, during it and for one that comes back.
- **The interface:** who has a list, what is told to the call when people come, go and come back with another source, what is kept, and signing out.
- **The settings:** another server, too many, and that all of them fit into the file.
- **Not tested by ear** with several people.
