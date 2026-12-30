# 0125. A disc for each person

- Status: Accepted
- Date: 2026-12-30

## Context

Messages stand in groups below a name (ADR 0121), and all names look the same. Who wrote what is seen only by reading.

## Decision

**A disc with the first letter of the name** is beside the first message of each group, beside everyone in a call, in the list of a channel's people and beside the user's own name. The messages of a group are all in line to the right of it. In a call it has a ring while that person speaks.

**Its color comes from the name,** one of eight, so it is the same everywhere, for everyone and after each start, and nothing has to be kept or sent. With more than a few people two may share one, so the color never says anything alone.

**The letter is written as the language of the app writes it:** `ismail` has İ in Turkish and I in English.

**A screen reader is not told of it,** as the name is right beside it. For that a text of the toolkit can be `untold`.

## Alternatives

- **Pictures that people choose.** They need uploads, checks and room on the server. They can take the place of the letter later.
- **A color from the account's number.** It would outlast a change of the name, but a message that waits to be sent has no number yet.

## Testing

- That every letter has a contrast of at least 4.5 to its disc in both color schemes, that names have all colors about as often, and the letter in two languages.
- That a text that is not told has its room and names nothing. The tests of rows that were there before found that the letter was read with the name at first.
