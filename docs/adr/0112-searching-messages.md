# 0112. Searching messages, also in Turkish and Japanese

- Status: Accepted
- Date: 2026-12-27

## Context

People look for something that was written long ago, and remember a word of it. The app has only the last messages of each channel at hand (ADR 0077), so the server has to look.

The search has to work in the languages of the community:

- **Turkish** has two letters `i`. `ISPARTA` and `ısparta` are the same word, as are `İZMİR` and `izmir`, but the usual rules make `isparta` of the first. Many people write `seker` for `şeker` when they are in a hurry. And words get endings: whoever looks for `kitap` also means `kitaplarımı` and `kitabı`.
- **Japanese** has no spaces between words. Which characters are a word, only a dictionary knows. The same word can be in Hiragana or Katakana, and in narrow or wide characters.

PostgreSQL has a search for texts, but it splits by spaces, and its rules for Turkish need a language to be chosen for each text. A message can have both languages in it, and English.

This is about the server and the protocol. The page of the app is decided on its own.

## Decision

**The server folds and splits the words itself, and PostgreSQL keeps and finds them.** `duydas_core::search` has the rules, without a database, so they are the same wherever PostgreSQL runs and whatever languages it knows. What they give goes into a `tsvector` with an index (GIN), which is made for this and part of every PostgreSQL. Nothing has to be installed.

**Folding takes away what people leave out or write differently:** capital letters, the marks of Latin, Greek and Cyrillic letters, and the dot of `i`, so that `i`, `ı`, `I` and `İ` are one letter. Wide and narrow characters get their usual form, and Katakana become Hiragana. The voicing marks of kana stay, as `か` and `が` are different sounds. This finds too much now and then: `kâr` is found with `kar`. That is better than not finding what is there.

**A word is found by its beginning.** Endings come after a word in Turkish, so nothing has to know them. The last letter of `kitap`, `kâğıt` and `çocuk` changes before a vowel, so `kitab-`, `kağıd-` and `çocuğ-` are looked for too, if the word has more than one vowel and a vowel follows. A single letter is only found as a word of its own, as nearly every message has a word that begins with it. An apostrophe ends a word, as in `Ankara'da`.

**Text without spaces is split into every two characters that follow each other,** and they have to be found in this order. So `検索` is in `全文検索機能`, whatever the words are, and no dictionary is needed that would be tens of megabytes and still not know the names. A single character finds each place where it is. The same goes for Chinese, Thai, Lao, Khmer and Burmese. Korean has spaces.

**A message is found if it has all words, in any order.** The names of its files count as well. The newest ones come first, 25 at a time, and the answer says where to go on. There is no ranking: in a chat people remember when something was better than how often it was said.

**It is `POST /v1/search`** with the text, and a channel if it is only about that. `GET` would put into the logs of proxies what people look for. The server does not write it down either. Who searches finds only what is in channels that they are in at that moment.

**The channel is in the index too,** as a word that nobody can write. So for a rare word the database does not even read the messages of other channels that have it. That makes such a search faster, and its time says less about what others write there (see the limits).

**The words go with the text,** in the same transaction. When a message is deleted, they go too, and the database refuses anything else. Only the index keeps a word that nobody else wrote, although it leads nowhere any more (see the limits).

**Messages from before are done in the background,** the newest first, for half a second at a time with a second between. If the database cannot do as many at once as usual, the server tries fewer. Until that is over, the oldest ones are not found. If the rules change, a change to the tables takes the words away, and the same happens again.

**What many messages have is looked for from the newest one on, and what few have in the index.** PostgreSQL would decide this by itself, from an estimate of how many messages have a word with this beginning. It has no good one: with a million messages it read all of them for a word that 46 had, which took more than a second. So the server first looks at the last 10,000 messages. If a page is not full after that, the word is rare, and the index has it.

**A search cannot hold up the others.** Of four requests that are with the database at once, two can be searches, of two different users. At most a hundred more can wait. Each may take five seconds, and none begins for a client that has gone. A user can search ten times in a row, and then once in two seconds. The text can have 200 characters.

## Alternatives

- **Letters in threes (`pg_trgm`).** It finds parts of words too, but not words of two letters, which are most of Japanese. The index is several times as large, and the module has to be installed.
- **PostgreSQL's rules for Turkish.** They cut endings off, and need to know that a text is Turkish. They do not fold `ş`, and make other words of English ones.
- **A dictionary for Japanese.** It gives real words, so `京都` is not found in `東京都`. It is a large file from somebody else, and has to be kept up to date.
- **A search of our own in memory.** Everything would have to be read at each start.
- **On the device.** For direct messages, which will be encrypted from end to end, there is no other way (ADR 0009). For channels it would need all of their messages on each device.

## Limits

- **It does not find the middle of a word:** `sever` does not find `özgürsever`. Nor does it find what is written wrong.
- **`京都` is found in `東京都`,** as every two characters count.
- **Words that change inside are other words.** `ağız` does not find `ağzı`, nor `git` the word `gidiyor`, as it has only one vowel.
- **Of two characters that follow each other in text without spaces, the first 256 places in a message count.** PostgreSQL keeps no more.
- **Of a word, 40 characters count.** Everything that begins with the same 40 is the same.
- **What was everywhere once and then stopped takes longest,** since the last 10,000 messages do not have it and the index has much of it. If that takes more than five seconds, the search fails.
- **The time of an answer says something about other channels.** The index has the words of all of them. Someone in an empty channel waited 12 ms for a word that is nowhere, and 32 ms for one that is in very many messages elsewhere. With enough tries, whoever has an account can learn that a word is common on the server, but not where, when or from whom. The limit on searches makes this slow. Only an index for each channel would end it.
- **The update takes longer than usual,** as the database reads all messages a few times and makes three indexes. The old messages are written anew after that, so the table can take twice the room for a while, and PostgreSQL uses the rest for new ones.
- **The words of a message are in the database two more times,** beside the text and in the index. The more different words, the more room: 3,000 of the longest messages there can be, of random Chinese characters, are 47 MB and took 903 MB. The limit on messages holds for these too, but whoever wants to fill the disk gets there sooner than before.
- **The index forgets no word by itself.** PostgreSQL takes out where a word was, but not the word. So one that was only in a deleted message, such as a password that was sent by mistake, stays in the files of the database until the index is made anew. The search does not find it, and it is not in backups that `pg_dump` makes, but whoever can read the files can. [Self-hosting](../self-hosting.md#deleted-messages) has the command. The server does not do it by itself, as it takes long and needs the room of a second index.

## How it was tested

- **The rules, without a database:** both languages with and without their marks, endings and changed letters, both kinds of kana, narrow characters, scripts without spaces, what is not found, and every character of Unicode. That the marks of letters come from Unicode's data is checked in CI, as for the other tables.
- **Against PostgreSQL 15 and 19:** words and names of files, channels of others, a user who is taken out, deleted messages, texts that look like the database's own language, a quarter of all characters that can be looked for, the longest message, pages of common and rare words among 25,000 messages, two that were written at the same time, and messages from before the update. That a deleted word stays in the index, and that the command takes it out, was looked up in the index's pages.
- **Over HTTPS:** pages, refusals, the limits, and places that no message can have.
- **How long it takes**, with `apps/duydas-server/examples/search.rs`: a million messages of made-up words in 20 channels, 19 of which the user is in, and PostgreSQL 19 in Docker on the same computer. Other programs kept it busy, so these are rather too high than too low. A page of 26:

| Looked for | Median | p99 |
|---|---|---|
| the most common word | 14 ms | 43 ms |
| two common words | 11 ms | 31 ms |
| one Chinese character | 7 ms | 8 ms |
| two of them | 21 ms | 27 ms |
| a word that 46 messages have | 30 ms | 39 ms |
| something that is not there | 13 ms | 13 ms |

  The next page takes as long. Preparing the million old messages took four minutes at full speed, so about twelve in a running server, which rests for twice as long as it works. The index of the words has 107 MB, and the table 314 MB for 61 MB of text, with the words and the room that the update left. It has not been measured with real conversations, nor on a small server.
