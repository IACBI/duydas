# 0095. Two-step sign-in in the app

- Status: Accepted
- Date: 2026-12-27

## Context

The server can ask for a code from an authenticator app when someone signs in (ADR 0094). The app could neither turn that on nor sign in with it, so whoever had turned it on some other way would have been locked out of the app.

## Decision

**The form for signing in asks for a code once the server wants one.** Most users have no second step, and a field that they leave empty each time would only make them wonder. So the form sends the name and the password alone, and the field for the code appears, with the keys in it, when the server says that both were right and a code is missing. It goes away with another server or name, as the code belongs to that account. A code that the server has or may have taken is taken out of the field, because none is taken twice; the password stays. Without a code the form is sent all the same, as the operator may have turned it off meanwhile, and the server asks again if it was not.

**Everyone has a page "Two-step sign-in"** beside the channels, once the app knows from the server who they are. It shows one of four things:

- **It is off.** What it is for, and a field for the password.
- **The key,** in groups of four, with a button to copy it and a field for the first code. Nothing has changed yet, and going back is one button.
- **The recovery codes.** They stay until the user says that they have saved them, also if they look at a channel meanwhile, as nobody can show them again.
- **It is on.** Fields for the password and a code, to turn it off. For another phone or new recovery codes the user turns it off and on again: that is rare, and one way less that can go wrong.

**What was typed and the key go with the page.** Whoever comes to the computer next finds neither. The key would be of no use anyway: opening the page again makes another one. The recovery codes are the exception. Signing out takes them too, so the app asks before it does that. Neither they nor the key stay in the toolkit's cache of texts once they are not shown any more.

**What another device or the operator changes is seen at once** when the server says it, and screen readers are told. Recovery codes that are still shown go when it is turned off, as they are worth nothing then.

**If no clear answer comes to the first code, the app asks the server whether it is on now.** If it is, the recovery codes were lost on the way. The page says so and how to get others, also when the user comes back to it, until it is turned off. It asks at once then, also if asking had failed before and was waiting for its next try. The app does not send the code again, as it holds only once.

**After too many wrong codes the page says that a recovery code still works,** and does not say how long to wait, as that differs.

## Limits

- **The key has to be typed or pasted into the other app.** A code to scan would be easier on a phone, and comes later.
- **What is copied is on the clipboard like any other text.** Programs that keep a history of the clipboard keep it too, and some systems pass it on to the user's other devices.
- **Closing the window takes recovery codes that were not saved with it,** without a question.
- **Whoever signs out while the first code is on its way** can find it turned on without having seen the recovery codes. The operator can turn it off.
- **The app does not say when an account has been guessed at.** The server does not tell it (ADR 0094).
- **There is no page for a new password in the app yet.** The client library can change it, with a code.

## Testing

- The pages without a thread, in every language and at several sizes: each of the four, where the keys are after each step, the keyboard alone, every refusal, an answer that never comes or comes after the page was left, and another device that turns it on or off meanwhile. Nothing that the interface and the thread for the server pass each other shows a secret in the debug output, and nothing is left after signing out.
- The threads against the small server in the test: each request and its answer, and signing in with a code.
- A screen reader turns it on in the real window on Windows and Linux.
- The requests themselves are tested against the real server on PostgreSQL (ADR 0094).
- Two independent reviews. They found among others that signing out threw recovery codes away without a question, that codes which no longer worked stayed on the page, that the notice about lost ones went away with the page, and that the key could appear after the page was left. All of that is corrected, with tests. One of them put 49 defects into the code, of which the tests missed 18; those that matter are noticed now.
- It has not been tried with a real authenticator app yet.
