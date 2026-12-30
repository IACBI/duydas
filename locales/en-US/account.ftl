### Choosing a server, signing in and signing out.

# Shown while the session of the last start is read.
opening = Opening…
# Heading of the screen that a second window shows.
already-open-heading = { app-name } is already open
# Below that heading.
already-open-body = Switch to the window that is open. You can close this one.
# Button that closes the window.
close-window = Close
# Label of the field for the server's address.
server-address = Server
# Example in the empty field for the server's address. Keep example.org: nobody can own that name.
server-address-example = chat.example.org
# Label of the field for the user's name.
user-name = User name
# Label of the field for the password.
password = Password
# Buttons beside the password that show it as it is, and as dots again.
password-show = Show password
password-hide = Hide password
# Below the field for a new password.
# Variables:
#   $count (Number) - the fewest characters
password-hint = At least { $count } characters. A password made of several words is easy to remember.

# Button in the sidebar, and the heading of the page for another password.
password-change-heading = Change password
# At the top of that page.
password-change-about = Changing it signs you out on all your other devices. Sign in there with the new password.
password-old = Current password
password-new = New password
# Button that changes it.
password-change = Change
# There is a field for the new one too, so it says which.
password-old-wrong = The current password is wrong.
# Once that is done. Also said by screen readers.
password-changed = Your password was changed, and all your other devices were signed out.
# When the server did not say whether it did.
password-may-be-changed = The server gave no clear answer, so your password may have been changed already. If you are signed out, try the new one first.
# When the server refused it, but the user has left the page or begun anew.
password-not-changed = Your password was not changed.

# Label of the field for a code from the user's authenticator app, such as Aegis or Google
# Authenticator.
code = Code
# Below that field. Recovery codes are those that the user wrote down when they set it up.
code-hint = Enter the code that your authenticator app shows, or one of your recovery codes.
# Label of the field for the code of an invite, when someone makes an account.
invite-code = Invite code
# Below that field.
invite-hint = Some servers need one for a new account.
# Button that signs in, and the heading above the fields.
sign-in = Sign in
# Button that makes an account and signs in, and the heading above the fields.
sign-up = Create account
# Link to the other form.
go-to-sign-up = I don't have an account
go-to-sign-in = I have an account
# In place of the button's text while the server is asked.
signing-in = Connecting…
# Button that ends the wait for the server.
cancel = Cancel
# Button that tries once more what did not work.
try-again = Try again
# In the sidebar.
# Variables:
#   $name (String) - the user's name
#   $server (String) - the server's address, e.g. "https://chat.example.org"
signed-in-as = { $name } on { $server }
# Button that signs out.
sign-out = Sign out
# In place of everything while the system's password store deletes the session.
signing-out = Signing out…
# In the sidebar, if the system has no store for secrets or did not take the session.
session-not-kept = Your system did not store the session. You will have to sign in again next time.

## Why it did not work

address-missing = Enter your server's address.
address-wrong = This is not a server's address. It looks like chat.example.org.
address-not-ascii = Enter the address in its xn-- form. Whoever runs the server knows it.
address-port-wrong = A port is a number from 1 to 65535.
address-insecure = Only a server on this computer can be used without https.
user-name-wrong = A user name has 2 to 32 characters: a to z, 0 to 9, dots, hyphens and underscores. It begins and ends with a letter or digit.
password-missing = Enter your password.
# Variables:
#   $count (Number) - the fewest characters
password-too-short = The password needs at least { $count } characters.
password-too-long = This password is too long.
error-unauthorized = The user name or password is wrong.
error-name-taken = Someone already has this user name.
error-banned = You are banned from this server.
code-missing = Enter the code.
# After the password was right. The field for the code is there then.
error-code-needed = This account also needs a code from your authenticator app.
error-code-wrong = This code is wrong, too old, or was used already. Enter the one that the app shows now.
error-codes-paused = There were too many wrong codes. Enter one of your recovery codes, or try again later.
error-sign-up-closed = You need an invite to create an account on this server. Ask whoever runs it.
error-invite-not-valid = This invite doesn't work. It may have expired or been used up. Ask for a new one.
error-too-many = Too many attempts. Wait a while and try again.
# Variables:
#   $count (Number) - seconds to wait
error-too-many-seconds =
    { $count ->
        [one] Too many attempts. Try again in one second.
       *[other] Too many attempts. Try again in { $count } seconds.
    }
error-app-too-old = This { app-name } is too old for the server. Update it.
error-server-too-old = The server is too old for this { app-name }. Ask whoever runs it to update it.
error-server-failed = The server has a problem. Try again later.
error-not-duydas = There is no { app-name } server at this address.
error-unreachable = The server can't be reached. Check the address and your connection.
error-not-trusted = The server couldn't prove that it is the right one, so nothing was sent to it. Check the address, and the date and time of this computer.
error-no-answer = The connection was lost. Try again.
# When someone makes an account, and the server did not say whether it did.
error-may-have-account = The server may have created the account already. Try to sign in.
error-store-closed = Your system's password store could not be opened, so your last session can't be read. Try again, or sign in.
error-not-forgotten = You are signed out, but your system's password store may still have the session. Try again to delete it.
error-system = Something that { app-name } needs is missing on this system.
# After the server ended the session, such as because the password was changed on another device.
error-session-over = The server ended your session. Sign in again.
# The same, after a change of the password to which the server gave no clear answer.
error-session-over-password = The server ended your session. Your password may be the new one already, so try that first.
# Asks before signing out while messages have not been sent.
# Variables:
#   $count (Number) - number of messages; use only for choosing the plural form
#   $countText (String) - the same number formatted for display
sign-out-unsent =
    { $count ->
        [one] One message has not been sent yet. If you sign out now, it is lost.
       *[other] { $countText } messages have not been sent yet. If you sign out now, they are lost.
    }
# The same for the codes that the user got for two-step sign-in and has not said to have saved.
sign-out-codes = You haven't said that you saved your recovery codes. If you sign out now, nobody can show them again.
# Button below these. The other one is "cancel".
sign-out-anyway = Sign out anyway
