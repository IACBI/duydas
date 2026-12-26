# 0082. When a message was written: the system's clock rules, and our own words

- Status: Accepted
- Date: 2026-12-26

## Context

Each message has the moment at which the server wrote it, in milliseconds since 1970 (ADR 0066). The app did not show it (ADR 0081), as that needs the user's time zone with all its rules: when clocks change, and when a country changed its mind about that. Those rules change several times a year.

## Decision

**The system tells the local time.** It has the rules, and its updates keep them right. `duydas-sys::clock` asks it for one moment at a time: `SystemTimeToTzSpecificLocalTimeEx` on Windows, `localtime_r` after `tzset` on macOS and Linux. A year with more than four digits is no time, so a hostile server cannot fill a line with one.

**Each message has the time of the day, and there is a date above the first of each day.** "Today" and "yesterday" would be wrong after midnight without anybody noticing, and a date never is.

**No date is shown that may have to go again.** Above the very first message that is here, there may be older ones of the same day. So it has a date only if nothing comes before it. The date is a row of its own in the list. So when it comes later, above a message that is on the screen, that message stays where it is. The arrow keys, and with them screen readers, stop at it like at a message.

**How a time is written follows the language of the interface,** as dates and numbers do (ADR 0022), by the short time of CLDR: `3:05 PM`, `15:05` in Turkish and Japanese, with a zero in front in Turkish only.

**The time is found out once, when the message comes to the screen.** If the user changes the time zone, messages show the new one after the channel is opened again. That was not tried.

## Not covered

- If the user chose another way to write the time in the system's settings, such as 24 hours with English, the app does not follow it.
- A message that the server does not have yet has no time.
- The time is the server's. If its clock is wrong, so is what the app shows.
- The day of the week.
- In the smallest window, a name of 32 very wide letters leaves too little room for the time, which then breaks into several lines.

## Testing

- What the system's own tools say of 14 moments, among them the minute before the clocks change and that of the change, in spring and in autumn, compared with ours: PowerShell on Windows, `date` on Linux and macOS. On the latter two in four time zones as well.
- The dates from days since 1970 that Windows needs, around leap days and centuries.
- The screen without a window, in every language: times, dates, a time that no clock shows, and older messages that come later, of the same day and of another one, which leave those on the screen in their place.
