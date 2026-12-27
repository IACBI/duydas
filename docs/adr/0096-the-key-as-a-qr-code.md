# 0096. The key for the authenticator app as a QR code

- Status: Accepted
- Date: 2026-12-27

## Context

To turn on two-step sign-in, a key has to get from the computer into an app on a phone (ADR 0095). It has 32 letters and digits, and typing them on a phone is slow and goes wrong easily. Those apps read the key off the screen if it is there as a QR code.

## Decision

**The page shows the key as a QR code, and beside it as text** for whoever has no camera or uses the app on the same computer.

**The code is made in `duydas-ui`**, from ISO/IEC 18004, as nothing in Duydaş comes from other crates (ADR 0021). It does only what this takes: bytes, one level of error correction (M, which survives 15 % of damage) and sizes up to version 20, which hold 666 bytes. The address here takes about 100.

**It is black on white in every theme**, with the four light squares around it that the standard asks for. Some readers do not find a light code on a dark ground. Each square is a whole number of physical pixels wide, so that all have the same size and sharp edges at every scale of the screen.

**It says what those apps expect:** `otpauth://totp/SERVER:USER?secret=KEY&issuer=SERVER`. That form comes from Google Authenticator and is written down in no standard. The number of digits, the seconds and the hash are left out, because they are what every app assumes, and some do not read them. The server is its name without the port, as a colon ends the name there. The colons of an IPv6 address become hyphens.

**Screen readers are told that there is a picture**, and what it is. For that the layer for them knows pictures now, on all three systems.

## Limits

- **Whoever sees the screen can take the key**, also from a photo of it. To use it they need to be signed in as the user, or have the password. The server keeps a key that was not confirmed until the user begins again, changes the password, or ten wrong codes came, also when the page is left.
- **The squares are not overwritten in memory** when the page is left, and neither are the steps to them nor the key as it is shown. Only the key that the app keeps is.
- **Two servers at one address with different ports look the same in the app** if the user's name is the same too.
- **It has not been read by a phone yet.** What read it is below.

## Alternatives considered

- **A picture from the server.** Then the server would need the code for it, and the app one more thing to load and to decode.
- **Smaller squares, or level L.** The code would take less room, but be harder to read off a dirty screen.
- **Only the text.** That is how it was, and it works, but most people know the other way.

## Testing

- The numbers are compared with the tables of the standard. The tests have a reader of their own, which checks the error correction too, for texts of a hundred lengths in all 20 sizes. It takes from the encoder where the marks are, so it does not notice if they are wrong.
- `zbar`, a reader that others wrote, read 88 of 88 codes, in all 20 sizes and with all eight masks. A test compares every square of these codes with what `zbar` read.
- In the real window on Windows, at a scale of 125 %, with the real server: `zbar` read the code from a picture of the window, `oathtool` made the six digits from it, and the server took them. It did not take them a second time, and took the next ones for signing in.
- The pixels are compared with what they should be at a scale of 150 %.
